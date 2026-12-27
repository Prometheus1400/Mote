//! Ignored storage-only benchmark. See experiments/06-session-resume/README.md.
#![allow(dead_code)]

use std::{io::Write, path::Path, process::Command, sync::Arc, time::Instant};

use mote::{
    contracts::{
        Call, Entry, ExtensionEntry, ForkRequest, Outcome, Record, RecordData, Reply,
        SessionBackend, Status,
    },
    extensions::host::{ROLE_SESSION_STORE, load as load_host},
    store::{BUNDLED_OWNER, FileByteStore, LuaSessionBackend, bundled},
};
use serde_json::json;
use tempfile::TempDir;

fn make_records(target_bytes: usize) -> Vec<Record> {
    let sizes = [1024usize, 2048, 10240, 32768];
    let mut records = Vec::new();
    let mut bytes = 0usize;
    let mut round = 0usize;
    while bytes < target_bytes {
        let mut group = Vec::with_capacity(8);
        let mut add = |entry| {
            let rec = Record {
                pos: (records.len() + group.len() + 1) as u64,
                entry,
            };
            bytes += serde_json::to_vec(&rec).unwrap().len() + 1;
            group.push(rec);
        };
        let bucket = round % 20;
        let select_size = sizes[if bucket < 11 {
            0
        } else if bucket < 16 {
            1
        } else if bucket < 19 {
            2
        } else {
            3
        }];
        add(Entry::User(text(
            select_size,
            round,
            "user asks to inspect the latest change",
        )));
        add(Entry::Assistant(Reply {
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: text(1024, round, "checking relevant files"),
            calls: vec![Call {
                id: format!("call-{round}"),
                name: "read".into(),
                args: "{\"path\":\"src/lib.rs\"}".into(),
            }],
            usage: None,
            metadata: None,
        }));
        add(Entry::Tool(Outcome {
            images: Vec::new(),
            id: format!("call-{round}"),
            status: Status::Succeeded,
            content: text(sizes[(round + 1) % 4], round, "file contents returned"),
            children: vec![],
        }));
        add(Entry::Assistant(Reply {
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: text(
                sizes[(round + 2) % 4],
                round,
                "The relevant code shows the current behavior.",
            ),
            calls: vec![],
            usage: None,
            metadata: None,
        }));
        if round % 50 == 0 {
            add(Entry::Extension(ExtensionEntry {
                owner: "provider.management".into(),
                kind: "model_selection".into(),
                payload: json!({"connection":"api-key","account":"fixture-account","model":format!("fixture-model-{round}")}),
            }));
        }
        if round % 24 == 0 {
            add(Entry::Extension(ExtensionEntry {
                owner: "bundled.context".into(),
                kind: "summary".into(),
                payload: json!({"covered_through":records.len()+4,"summary":text(1024,round,"Earlier work: inspected files and completed the requested checks.")}),
            }));
        }
        add(Entry::User(text(
            1024,
            round,
            "Can you explain what changed?",
        )));
        add(Entry::Assistant(Reply {
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: text(1024, round, "I will explain the observed change."),
            calls: vec![],
            usage: None,
            metadata: None,
        }));
        records.extend(group);
        round += 1;
    }
    for (i, record) in records.iter_mut().enumerate() {
        record.pos = (i + 1) as u64;
    }
    records
}

fn text(size: usize, seed: usize, prefix: &str) -> String {
    let mut out = format!("{prefix}; synthetic fixture exchange {seed}. ");
    while out.len() + 80 < size {
        out.push_str(
            "The assistant inspected the repository source and returned relevant evidence. ",
        );
    }
    out.truncate(size.min(out.len()));
    out
}

async fn open_jsonl(root: &Path) -> (mote::extensions::host::Loaded, LuaSessionBackend) {
    std::fs::create_dir_all(root).unwrap();
    let init = root.join("jsonl-init.lua");
    std::fs::write(
        &init,
        "return {{name='bundled.store',opts={backend='jsonl'}}}\n",
    )
    .unwrap();
    let loaded = load_host(Some(&init), bundled()).await.unwrap();
    assert_eq!(loaded.selected(ROLE_SESSION_STORE), Some(BUNDLED_OWNER));
    let store = Arc::new(FileByteStore::new(root).unwrap());
    let backend = LuaSessionBackend::new(loaded.host.clone(), BUNDLED_OWNER).with_store_io(store);
    (loaded, backend)
}

async fn open_bundled_sqlite(root: &Path) -> (mote::extensions::host::Loaded, LuaSessionBackend) {
    std::fs::create_dir_all(root).unwrap();
    let loaded = load_host(None, bundled()).await.unwrap();
    assert_eq!(loaded.selected(ROLE_SESSION_STORE), Some(BUNDLED_OWNER));
    let store = Arc::new(FileByteStore::new(root).unwrap());
    let backend = LuaSessionBackend::new(loaded.host.clone(), BUNDLED_OWNER)
        .with_store_io(store)
        .with_latest(true);
    (loaded, backend)
}

async fn open_sqlite(
    root: &Path,
    module_dir: &Path,
    module_name: &str,
) -> (mote::extensions::host::Loaded, LuaSessionBackend) {
    std::fs::create_dir_all(root).unwrap();
    std::fs::create_dir_all(module_dir).unwrap();
    let module = compile_sqlite(module_dir);
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/sqlite-store");
    let init = root.join("init.lua");
    let q = |p: &Path| serde_json::to_string(&p.display().to_string()).unwrap();
    let exp = Path::new(env!("CARGO_MANIFEST_DIR")).join("experiments/06-session-resume");
    let source = format!(
        "package.path = {} .. '/?.lua;' .. {} .. '/?.lua;' .. package.path\npackage.cpath = {} .. '/?.so;' .. package.cpath\nlocal store = require({})\nreturn {{{{ name='bench-sqlite', opts={{ path={} }}, setup=function(opts) store.install(mote, opts) end }}}}\n",
        q(&example),
        q(&exp),
        q(module.0.parent().unwrap()),
        serde_json::to_string(module_name).unwrap(),
        q(&root.join("sessions.sqlite3"))
    );
    std::fs::write(&init, source).unwrap();
    let loaded = load_host(Some(&init), bundled()).await.unwrap();
    let owner = loaded
        .selected(ROLE_SESSION_STORE)
        .expect("selected SQLite store");
    assert_eq!(owner, "bench-sqlite");
    let store = Arc::new(FileByteStore::new(root).unwrap());
    let backend = LuaSessionBackend::new(loaded.host.clone(), owner).with_store_io(store);
    (loaded, backend)
}

async fn scan_latest_model(
    backend: &LuaSessionBackend,
    id: &str,
    through: u64,
    wanted: Option<&str>,
) -> Option<String> {
    let mut last = through;
    while last > 0 {
        let first = last.saturating_sub(127).max(1);
        let page = backend.read(id, first, last).await.unwrap();
        if let Some(model) = page
            .records
            .iter()
            .rev()
            .find_map(|record| match &record.entry {
                Entry::Extension(extension)
                    if extension.owner == "provider.management"
                        && extension.kind == "model_selection" =>
                {
                    extension
                        .payload
                        .get("model")
                        .and_then(|v| v.as_str())
                        .filter(|model| wanted.is_none_or(|wanted| *model == wanted))
                        .map(str::to_owned)
                }
                _ => None,
            })
        {
            return Some(model);
        }
        last = first.saturating_sub(1);
    }
    None
}

async fn backend_for(
    name: &str,
    root: &Path,
    modules: &Path,
) -> (mote::extensions::host::Loaded, LuaSessionBackend) {
    match name {
        "jsonl" => open_jsonl(root).await,
        "bundled" => open_bundled_sqlite(root).await,
        "sqlite" => open_sqlite(root, modules, "sqlite-store").await,
        "indexed" => open_sqlite(root, modules, "indexed-sqlite-store").await,
        _ => unreachable!(),
    }
}

fn write_fixture(path: &Path, target_bytes: usize) -> (u64, u64) {
    let records = make_records(target_bytes);
    let mut file = std::fs::File::create(path).unwrap();
    let header = json!({"mote_header":1,"id":"bench","directory":"/synthetic/work"});
    let mut bytes = serde_json::to_vec(&header).unwrap();
    bytes.push(b'\n');
    file.write_all(&bytes).unwrap();
    let mut data_bytes = 0u64;
    for record in &records {
        let mut line = serde_json::to_vec(&RecordData::from(record)).unwrap();
        line.push(b'\n');
        data_bytes += line.len() as u64;
        file.write_all(&line).unwrap();
    }
    file.sync_all().unwrap();
    (records.len() as u64, data_bytes)
}

fn seed_sqlite(db: &Path, session_id: &str, directory: &Path, fixture: &Path, mode: &str) -> u64 {
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("experiments/06-session-resume/seed_sqlite.py");
    let out = Command::new("python3")
        .arg(script)
        .arg(db)
        .arg(session_id)
        .arg(directory)
        .arg(fixture)
        .arg(mode)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

fn seed_bundled_sqlite(db: &Path, session_id: &str, directory: &Path, fixture: &Path) -> u64 {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("experiments/06-session-resume/seed_bundled_sqlite.py");
    let out = Command::new("python3")
        .arg(script)
        .arg(db)
        .arg(session_id)
        .arg(directory)
        .arg(fixture)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

fn compile_sqlite(module_dir: &Path) -> PathBufExt {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sqlite_native/lsqlite3.c");
    let out = module_dir.join("lsqlite3.so");
    let mut cc = Command::new("cc");
    if cfg!(target_os = "macos") {
        cc.args(["-fPIC", "-bundle", "-undefined", "dynamic_lookup"]);
    } else {
        cc.args(["-fPIC", "-shared"]);
    }
    let result = cc
        .arg("-o")
        .arg(&out)
        .arg(source)
        .arg("-lsqlite3")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    PathBufExt(out)
}
struct PathBufExt(std::path::PathBuf);

#[tokio::test]
#[ignore = "release storage benchmark; run explicitly as documented"]
async fn benchmark_session_resume_storage() {
    let _ = (compile_sqlite, make_records);
    // Full controlled runs are added after the fixture-generation smoke check.
    let root = TempDir::new().unwrap();
    let (_loaded, backend) = open_jsonl(&root.path().join("jsonl")).await;
    let started = Instant::now();
    let desc = backend
        .create("bench", Path::new("/synthetic/work"))
        .await
        .unwrap();
    let sample = make_records(64 * 1024);
    let record_count = sample.len();
    let encoded_bytes: usize = sample
        .iter()
        .map(|r| serde_json::to_vec(r).unwrap().len() + 1)
        .sum();
    for record in sample {
        backend.append(record).await.unwrap();
    }
    let (_loaded2, backend2) = open_jsonl(&root.path().join("jsonl")).await;
    let reopen_started = Instant::now();
    let reopened = backend2.open(&desc.id).await.unwrap().descriptor;
    let reopen_elapsed = reopen_started.elapsed();
    let page_started = Instant::now();
    let page = backend2
        .read(
            &desc.id,
            reopened.confirmed.saturating_sub(9).max(1),
            reopened.confirmed,
        )
        .await
        .unwrap();
    let page_elapsed = page_started.elapsed();
    assert!(!page.records.is_empty());
    eprintln!(
        "jsonl smoke: target=65536 encoded_bytes={encoded_bytes} records={record_count} append+sync={:?} cold_backend_open={reopen_elapsed:?} recent_10_page={page_elapsed:?}",
        started.elapsed()
    );

    let sql_root = root.path().join("sqlite");
    let module_dir = root.path().join("modules");
    let (_sql_loaded, sql) = open_sqlite(&sql_root, &module_dir, "sqlite-store").await;
    let sql_desc = sql
        .create("bench", Path::new("/synthetic/work"))
        .await
        .unwrap();
    let sample = make_records(64 * 1024);
    let sql_start = Instant::now();
    for record in sample {
        sql.append(record).await.unwrap();
    }
    let sql_append = sql_start.elapsed();
    let (_sql_loaded2, sql2) = open_sqlite(&sql_root, &module_dir, "sqlite-store").await;
    let sql_open_start = Instant::now();
    let sql_reopened = sql2.open(&sql_desc.id).await.unwrap().descriptor;
    let sql_open = sql_open_start.elapsed();
    let sql_page_start = Instant::now();
    let sql_page = sql2
        .read(
            &sql_desc.id,
            sql_reopened.confirmed.saturating_sub(9).max(1),
            sql_reopened.confirmed,
        )
        .await
        .unwrap();
    let sql_page_elapsed = sql_page_start.elapsed();
    assert!(!sql_page.records.is_empty());
    eprintln!(
        "sqlite-example smoke: target=65536 records={} append+transaction={sql_append:?} cold_backend_open={sql_open:?} recent_10_page={sql_page_elapsed:?}",
        sql_reopened.confirmed
    );

    let exp_root = root.path().join("indexed-sqlite");
    let (_exp_loaded, exp) = open_sqlite(&exp_root, &module_dir, "indexed-sqlite-store").await;
    exp.create("bench", Path::new("/synthetic/work"))
        .await
        .unwrap();
    let sample = make_records(64 * 1024);
    let exp_start = Instant::now();
    for record in sample {
        exp.append(record).await.unwrap();
    }
    let exp_append = exp_start.elapsed();
    let exp_db = exp_root.join("sessions.sqlite3");
    let query = Command::new("sqlite3").arg(&exp_db).arg("SELECT count(*) FROM mote_model_selections; SELECT count(*) FROM mote_compaction_checkpoints;").output().unwrap();
    assert!(
        query.status.success(),
        "{}",
        String::from_utf8_lossy(&query.stderr)
    );
    eprintln!(
        "indexed-sqlite prototype smoke: append+index={exp_append:?} model/checkpoint rows={}",
        String::from_utf8_lossy(&query.stdout)
            .trim()
            .replace('\n', "/")
    );
}

#[tokio::test]
#[ignore = "10/100/1000 MiB storage-only benchmark; run explicitly after smoke"]
async fn benchmark_session_resume_sizes() {
    let root = TempDir::new().unwrap();
    let modules = root.path().join("modules");
    std::fs::create_dir_all(&modules).unwrap();
    compile_sqlite(&modules);
    for target in [10usize, 100, 1000].map(|mib| mib * 1024 * 1024) {
        let mib = target / (1024 * 1024);
        let case = root.path().join(format!("{mib}m"));
        std::fs::create_dir_all(&case).unwrap();
        let fixture = case.join("transcript.jsonl");
        let gen_start = Instant::now();
        let (count, bytes) = write_fixture(&fixture, target);
        eprintln!(
            "SIZE {mib} MiB: records={count} bytes={bytes} generation={:?}",
            gen_start.elapsed()
        );
        for name in ["jsonl", "sqlite", "indexed", "bundled"] {
            let backend_root = case.join(name);
            std::fs::create_dir_all(&backend_root).unwrap();
            if name == "jsonl" {
                std::fs::copy(&fixture, backend_root.join("bench.jsonl")).unwrap();
            } else if name == "bundled" {
                let seeded = seed_bundled_sqlite(
                    &backend_root.join("sessions.sqlite3"),
                    "bench",
                    Path::new("/synthetic/work"),
                    &fixture,
                );
                assert_eq!(seeded, count);
            } else {
                let seeded = seed_sqlite(
                    &backend_root.join("sessions.sqlite3"),
                    "bench",
                    Path::new("/synthetic/work"),
                    &fixture,
                    name,
                );
                assert_eq!(seeded, count);
            }
            let mut opens = Vec::new();
            let mut pages = Vec::new();
            let mut recent = Vec::new();
            let mut old = Vec::new();
            let mut absent = Vec::new();
            let mut latest_indexed = Vec::new();
            let mut confirmed = 0;
            for _ in 0..3 {
                let (_loaded, backend) = backend_for(name, &backend_root, &modules).await;
                let start = Instant::now();
                let descriptor = backend.open("bench").await.unwrap().descriptor;
                opens.push(start.elapsed().as_nanos());
                confirmed = descriptor.confirmed;
                let start = Instant::now();
                let page = backend
                    .read("bench", confirmed.saturating_sub(9).max(1), confirmed)
                    .await
                    .unwrap();
                pages.push(start.elapsed().as_nanos());
                assert_eq!(page.records.len(), 10);
                let start = Instant::now();
                assert!(
                    scan_latest_model(&backend, "bench", confirmed, None)
                        .await
                        .is_some()
                );
                recent.push(start.elapsed().as_nanos());
                let start = Instant::now();
                assert!(
                    scan_latest_model(&backend, "bench", 20, None)
                        .await
                        .is_some()
                );
                old.push(start.elapsed().as_nanos());
                if name == "bundled" {
                    let start = Instant::now();
                    let latest = backend
                        .latest("bench", confirmed, "provider.management", "model")
                        .await
                        .unwrap();
                    latest_indexed.push(start.elapsed().as_nanos());
                    assert!(latest.is_some());
                }
                let start = Instant::now();
                assert!(
                    scan_latest_model(&backend, "bench", confirmed, Some("absent-model"))
                        .await
                        .is_none()
                );
                absent.push(start.elapsed().as_nanos());
            }
            eprintln!(
                "  {name}: open_ns={opens:?} page10_ns={pages:?} latest_recent_ns={recent:?} latest_old_ns={old:?} absent_ns={absent:?} latest_api_indexed_ns={latest_indexed:?}"
            );
            let (_loaded, backend) = backend_for(name, &backend_root, &modules).await;
            backend.open("bench").await.unwrap();
            let fork_start = Instant::now();
            let child = backend
                .fork(ForkRequest {
                    id: None,
                    parent: "bench".into(),
                    through: confirmed,
                    directory_override: None,
                })
                .await
                .unwrap();
            let fork_ns = fork_start.elapsed().as_nanos();
            let append_start = Instant::now();
            let position = backend
                .append(Record {
                    pos: confirmed + 1,
                    entry: Entry::Extension(ExtensionEntry {
                        owner: "bench".into(),
                        kind: "confirmed_append".into(),
                        payload: json!({"synthetic":true}),
                    }),
                })
                .await
                .unwrap();
            let append_ns = append_start.elapsed().as_nanos();
            assert_eq!(position, confirmed + 1);
            assert_eq!(child.confirmed, confirmed);
            eprintln!("    confirmed_append_ns={append_ns} fork_ns={fork_ns} position={position}");
        }
        let indexed_db = case.join("indexed/sessions.sqlite3");
        let query = Command::new("python3")
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("experiments/06-session-resume/query_index.py"),
            )
            .arg(indexed_db)
            .arg("bench")
            .arg(count.to_string())
            .arg("20")
            .output()
            .unwrap();
        assert!(
            query.status.success(),
            "{}",
            String::from_utf8_lossy(&query.stderr)
        );
        eprintln!(
            "  indexed_hot_queries_ns: {}",
            String::from_utf8_lossy(&query.stdout)
                .trim()
                .replace('\n', ", ")
        );
    }
}
