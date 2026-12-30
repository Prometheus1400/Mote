//! Offline conformance checks for the bundled SQLite and JSONL policies.
use std::path::Path;
use std::sync::Arc;

use mote::contracts::{
    AgentMessage, Entry, ExtensionEntry, Fault, ForkRequest, Lineage, Record, Reply,
    SessionBackend, SessionDescriptor,
};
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
                thinking: String::new(),
                sources: Vec::new(),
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
            id: None,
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

/// One Mote process: its own VM, store service and cached session state.
struct Process {
    _loaded: host::Loaded,
    backend: LuaSessionBackend,
}

async fn process(temp: &Path, backend_name: &str) -> Process {
    let init = temp.join(format!("{backend_name}.lua"));
    std::fs::write(
        &init,
        format!("return {{{{name='bundled.store',opts={{backend='{backend_name}'}}}}}}"),
    )
    .unwrap();
    let loaded = host::load(Some(&init), bundled()).await.unwrap();
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let io = Arc::new(FileByteStore::new(&temp.join("store")).unwrap());
    let backend = LuaSessionBackend::new(loaded.host.clone(), BUNDLED_OWNER)
        .with_ready(loaded.store_implements(BUNDLED_OWNER, "ready"))
        .with_store_io(io);
    Process {
        _loaded: loaded,
        backend,
    }
}

/// A session as a launch opens it: the store has not heard of it.
fn new_session(id: &str) -> SessionDescriptor {
    SessionDescriptor {
        id: id.into(),
        directory: "/work/project".into(),
        ..SessionDescriptor::default()
    }
}

/// `ready` spares a launch the listing, so no one looks for the ID of a new
/// session: the store's `create` and `fork` have to refuse a taken one when the
/// first record arrives.
#[tokio::test]
async fn a_taken_id_is_refused_at_the_first_record() {
    for backend_name in ["sqlite", "jsonl"] {
        let temp = TempDir::new().unwrap();
        let first = process(temp.path(), backend_name).await;
        let answer = Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                text: "answer".into(),
                thinking: String::new(),
                sources: vec![],
                calls: vec![],
                usage: None,
                effort: None,
                replay: None,
                metadata: None,
            }),
        };
        for id in ["parent", "taken"] {
            first
                .backend
                .create(id, Path::new("/work/project"))
                .await
                .unwrap();
            first.backend.append(user(1, "kept")).await.unwrap();
            first.backend.append(answer.clone()).await.unwrap();
        }

        let new = new_session("taken");
        let rewound = SessionDescriptor {
            lineage: Lineage {
                parent: Some("parent".into()),
                forked_through: Some(2),
            },
            confirmed: 2,
            ..new.clone()
        };
        for (session, pos) in [(new, 1), (rewound, 3)] {
            let second = process(temp.path(), backend_name).await;
            second.backend.open_unsaved(session).await.unwrap();
            let refused = second.backend.append(user(pos, "other")).await;
            let refused = format!("{:?}", refused.unwrap_err());
            assert!(refused.contains("exists"), "{backend_name}: {refused}");
            assert!(refused.contains("taken"), "{backend_name}: {refused}");
        }

        let fresh = process(temp.path(), backend_name).await;
        let opened = fresh.backend.open("taken").await.unwrap();
        assert_eq!(opened.descriptor.confirmed, 2, "{backend_name}");
        assert_eq!(opened.descriptor.lineage.parent, None, "{backend_name}");
        assert_eq!(
            fresh.backend.read("taken", 1, 9).await.unwrap().records,
            [user(1, "kept"), answer],
            "{backend_name}"
        );
    }
}

/// A JSONL store whose directory cannot be read fails at launch. The directory
/// is taken away rather than locked, since permissions do not stop root.
#[tokio::test]
async fn an_unreadable_jsonl_directory_is_reported_at_launch() {
    let temp = TempDir::new().unwrap();
    let mote = process(temp.path(), "jsonl").await;
    std::fs::remove_dir(temp.path().join("store")).unwrap();
    std::fs::write(temp.path().join("store"), "not a directory").unwrap();
    let refused = mote.backend.open_unsaved(new_session("s1")).await;
    let refused = refused.unwrap_err();
    assert!(
        matches!(&refused, Fault::Extension { owner, message }
            if owner == BUNDLED_OWNER && message.contains("store root")),
        "{refused:?}"
    );
}

#[tokio::test]
async fn both_stores_say_whether_they_can_be_used() {
    for backend_name in ["sqlite", "jsonl"] {
        let init = format!("return {{{{name='bundled.store',opts={{backend='{backend_name}'}}}}}}");
        let temp = TempDir::new().unwrap();
        std::fs::write(temp.path().join("init.lua"), init).unwrap();
        let loaded = host::load(Some(&temp.path().join("init.lua")), bundled())
            .await
            .unwrap();
        assert!(
            loaded.store_implements(BUNDLED_OWNER, "ready"),
            "{backend_name}"
        );
    }
}

fn user(pos: u64, text: &str) -> Record {
    Record {
        pos,
        entry: Entry::User(text.into()),
    }
}

/// The same session resumed in two terminals. The second writer must get an
/// error, not overwrite the first or leave a history that no longer opens.
#[tokio::test]
async fn second_process_cannot_overwrite_or_duplicate_a_record() {
    for backend_name in ["sqlite", "jsonl"] {
        let temp = TempDir::new().unwrap();
        let first = process(temp.path(), backend_name).await;
        first
            .backend
            .create("s1", Path::new("/work/project"))
            .await
            .unwrap();
        first.backend.append(user(1, "shared")).await.unwrap();
        let second = process(temp.path(), backend_name).await;
        second.backend.open("s1").await.unwrap();

        first.backend.append(user(2, "from first")).await.unwrap();
        let refused = second.backend.append(user(2, "from second")).await;
        assert!(refused.is_err(), "{backend_name}: {refused:?}");
        // The refusal must not disturb the process that got there first.
        first.backend.append(user(3, "still first")).await.unwrap();

        let fresh = process(temp.path(), backend_name).await;
        let opened = fresh.backend.open("s1").await.unwrap();
        assert_eq!(opened.descriptor.confirmed, 3, "{backend_name}");
        assert_eq!(
            fresh.backend.read("s1", 1, 9).await.unwrap().records,
            [
                user(1, "shared"),
                user(2, "from first"),
                user(3, "still first")
            ],
            "{backend_name}"
        );
    }
}

#[tokio::test]
async fn both_stores_keep_thinking_separate_from_the_answer_on_reopen_and_fork() {
    for backend_name in ["sqlite", "jsonl"] {
        let temp = TempDir::new().unwrap();
        let first = process(temp.path(), backend_name).await;
        first
            .backend
            .create("s1", Path::new("/work/project"))
            .await
            .unwrap();
        first.backend.append(user(1, "question")).await.unwrap();
        let answer = Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                text: "answer".into(),
                thinking: "provider thought".into(),
                sources: vec![],
                calls: vec![],
                usage: None,
                effort: None,
                replay: None,
                metadata: None,
            }),
        };
        first.backend.append(answer.clone()).await.unwrap();
        drop(first);
        let fresh = process(temp.path(), backend_name).await;
        fresh.backend.open("s1").await.unwrap();
        assert_eq!(
            fresh.backend.read("s1", 2, 2).await.unwrap().records,
            std::slice::from_ref(&answer)
        );
        let child = fresh
            .backend
            .fork(ForkRequest {
                id: None,
                parent: "s1".into(),
                through: 2,
                directory_override: None,
            })
            .await
            .unwrap();
        assert_eq!(
            fresh.backend.read(&child.id, 2, 2).await.unwrap().records,
            [answer]
        );
    }
}

/// Two first launches both see an empty database. Resetting `user_version`
/// replays what the slower one does after the faster one made the tables.
#[tokio::test]
async fn first_launch_race_does_not_fail_on_existing_tables() {
    let temp = TempDir::new().unwrap();
    let winner = process(temp.path(), "sqlite").await;
    winner
        .backend
        .create("s1", Path::new("/work/project"))
        .await
        .unwrap();
    winner.backend.append(user(1, "kept")).await.unwrap();
    rusqlite::Connection::open(temp.path().join("store/sessions.sqlite3"))
        .unwrap()
        .execute_batch("PRAGMA user_version=0")
        .unwrap();

    let loser = process(temp.path(), "sqlite").await;
    loser
        .backend
        .create("s2", Path::new("/work/project"))
        .await
        .unwrap();
    assert_eq!(
        loser.backend.read("s1", 1, 9).await.unwrap().records,
        [user(1, "kept")]
    );
}

#[tokio::test]
async fn unusable_database_is_reported_and_left_untouched() {
    let database = |batch: &str| {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("made.sqlite3");
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(batch)
            .unwrap();
        std::fs::read(&path).unwrap()
    };
    let newer = database("CREATE TABLE future(x); PRAGMA user_version=3");
    let older = database("CREATE TABLE sessions(id TEXT PRIMARY KEY); PRAGMA user_version=1");
    for (contents, reason) in [
        (newer, "newer than this Mote"),
        (older, "made by an older Mote; move it out"),
        (
            b"not a database, but the user's file\n".repeat(40),
            "not a database",
        ),
    ] {
        let temp = TempDir::new().unwrap();
        let store = temp.path().join("store");
        std::fs::create_dir(&store).unwrap();
        let path = store.join("sessions.sqlite3");
        std::fs::write(&path, &contents).unwrap();
        let mote = process(temp.path(), "sqlite").await;
        for error in [
            // What a launch asks of the store.
            format!(
                "{:?}",
                mote.backend
                    .open_unsaved(new_session("s0"))
                    .await
                    .unwrap_err()
            ),
            format!("{:?}", mote.backend.list().await.unwrap_err()),
            format!(
                "{:?}",
                mote.backend
                    .create("s1", Path::new("/work/project"))
                    .await
                    .unwrap_err()
            ),
        ] {
            assert!(error.contains(reason), "expected {reason:?} in {error}");
        }
        assert_eq!(std::fs::read(&path).unwrap(), contents);
    }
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

/// The list says what each session is and orders them by last use.
#[tokio::test]
async fn sqlite_lists_names_previews_and_last_use() {
    let temp = TempDir::new().unwrap();
    let mote = process(temp.path(), "sqlite").await;
    let named = |pos, title: &str| Record {
        pos,
        entry: Entry::Extension(ExtensionEntry {
            owner: "mote.session".into(),
            kind: "title".into(),
            payload: json!({"title": title}),
        }),
    };
    for id in ["a", "b", "empty"] {
        mote.backend
            .create(id, Path::new("/work/project"))
            .await
            .unwrap();
    }
    mote.backend.open("a").await.unwrap();
    mote.backend.append(named(1, "first name")).await.unwrap();
    mote.backend.append(user(2, "first prompt")).await.unwrap();
    mote.backend.append(user(3, "second prompt")).await.unwrap();
    mote.backend.append(named(4, "second name")).await.unwrap();
    mote.backend.open("b").await.unwrap();
    // Text a plugin sent is not what the user asked for.
    let sent = Entry::Message(AgentMessage {
        from: "watcher".into(),
        text: "a build ended".into(),
        display: None,
    });
    let sent = Record {
        pos: 1,
        entry: sent,
    };
    mote.backend.append(sent).await.unwrap();
    mote.backend.append(user(2, "other")).await.unwrap();

    // Set the clock's part by hand: the order must follow the column.
    let connection =
        rusqlite::Connection::open(temp.path().join("store/sessions.sqlite3")).unwrap();
    connection
        .execute_batch(
            "UPDATE sessions SET updated_at=1000;
             UPDATE sessions SET updated_at=NULL WHERE id='empty'",
        )
        .unwrap();
    mote.backend.open("a").await.unwrap();
    mote.backend.append(user(5, "again")).await.unwrap();

    let listed = mote.backend.list().await.unwrap();
    let ids: Vec<&str> = listed.iter().map(|session| session.id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "empty"]);
    assert_eq!(listed[0].title.as_deref(), Some("second name"));
    assert_eq!(listed[0].preview.as_deref(), Some("first prompt"));
    assert!(listed[0].created_at.unwrap() > 1000);
    assert!(listed[0].updated_at.unwrap() >= listed[0].created_at.unwrap());
    assert_eq!(listed[1].title, None);
    assert_eq!(listed[1].preview.as_deref(), Some("other"));
    assert_eq!(listed[1].updated_at, Some(1000));
    assert_eq!((&listed[2].preview, listed[2].updated_at), (&None, None));

    // A fork takes the name along, with times of its own.
    let answer = Entry::Assistant(Reply {
        thinking: String::new(),
        sources: Vec::new(),
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: "answer".into(),
        calls: vec![],
    });
    mote.backend
        .append(Record {
            pos: 6,
            entry: answer,
        })
        .await
        .unwrap();
    mote.backend.append(named(7, "third name")).await.unwrap();
    let child = mote
        .backend
        .fork(ForkRequest {
            id: None,
            parent: "a".into(),
            through: 7,
            directory_override: None,
        })
        .await
        .unwrap();
    assert!(child.updated_at.unwrap() > 1000);
    let listed = mote.backend.list().await.unwrap();
    let child = listed
        .iter()
        .find(|session| session.id == child.id)
        .unwrap();
    assert_eq!(child.title.as_deref(), Some("third name"));
}
