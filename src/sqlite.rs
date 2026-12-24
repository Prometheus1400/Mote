//! Asynchronous SQLite bindings for trusted Lua extensions.
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use mlua::{Lua, LuaSerdeExt, Table, Value};
use rusqlite::{Connection, params_from_iter, types::Value as SqlValue};

struct Database {
    connection: Mutex<Option<Connection>>,
    gate: Arc<tokio::sync::Mutex<()>>,
    interrupt: Arc<rusqlite::InterruptHandle>,
}
struct InterruptOnDrop {
    handle: Arc<rusqlite::InterruptHandle>,
    permit: Arc<tokio::sync::OwnedMutexGuard<()>>,
    armed: bool,
}
impl Drop for InterruptOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.handle.interrupt();
        }
    }
}

fn params(table: Option<Table>) -> mlua::Result<Vec<SqlValue>> {
    let Some(table) = table else {
        return Ok(Vec::new());
    };
    table
        .sequence_values::<Value>()
        .map(|item| {
            let value = item?;
            Ok(match value {
                Value::Nil => SqlValue::Null,
                Value::LightUserData(p) if p.0.is_null() => SqlValue::Null,
                Value::String(s) => SqlValue::Text(s.to_str()?.to_owned()),
                Value::Integer(i) => SqlValue::Integer(i),
                Value::Number(n) => SqlValue::Real(n),
                other => {
                    return Err(mlua::Error::external(format!(
                        "unsupported SQLite parameter: {}",
                        other.type_name()
                    )));
                }
            })
        })
        .collect()
}
fn from_sql(lua: &Lua, value: SqlValue) -> mlua::Result<Value> {
    Ok(match value {
        SqlValue::Null => Value::NULL,
        SqlValue::Integer(i) => Value::Integer(i),
        SqlValue::Real(n) => Value::Number(n),
        SqlValue::Text(s) => Value::String(lua.create_string(s)?),
        SqlValue::Blob(b) => Value::String(lua.create_string(b)?),
    })
}
fn row_table(lua: &Lua, names: &[String], values: Vec<SqlValue>) -> mlua::Result<Table> {
    let row = lua.create_table()?;
    for (name, value) in names.iter().zip(values) {
        row.set(name.as_str(), from_sql(lua, value)?)?;
    }
    Ok(row)
}

async fn acquire(db: &Arc<Database>) -> InterruptOnDrop {
    let permit = Arc::new(db.gate.clone().lock_owned().await);
    InterruptOnDrop {
        handle: db.interrupt.clone(),
        permit,
        armed: true,
    }
}
fn db_table(lua: &Lua, database: Arc<Database>) -> mlua::Result<Table> {
    let db = lua.create_table()?;
    let state = database.clone();
    db.set(
        "execute",
        lua.create_async_function(
            move |_lua, (_self, sql, args): (Table, String, Option<Table>)| {
                let state = state.clone();
                async move {
                    let p = params(args)?;
                    let mut cancellation = acquire(&state).await;
                    let permit = cancellation.permit.clone();
                    let worker = state.clone();
                    let task = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        let lock = worker.connection.lock().map_err(|e| e.to_string())?;
                        let conn = lock.as_ref().ok_or("database is closed")?;
                        conn.prepare_cached(&sql)
                            .and_then(|mut stmt| stmt.execute(params_from_iter(p)))
                            .map_err(|e| e.to_string())
                    })
                    .await;
                    cancellation.armed = false;
                    task.map_err(mlua::Error::external)?
                        .map_err(mlua::Error::external)
                }
            },
        )?,
    )?;
    for (method, one) in [("query", false), ("query_one", true)] {
        let state = database.clone();
        db.set(
            method,
            lua.create_async_function(
                move |lua, (_self, sql, args): (Table, String, Option<Table>)| {
                    let state = state.clone();
                    async move {
                        let p = params(args)?;
                        let mut cancellation = acquire(&state).await;
                        let permit = cancellation.permit.clone();
                        let worker = state.clone();
                        let task = tokio::task::spawn_blocking(move || {
                            let _permit = permit;
                            let lock = worker.connection.lock().map_err(|e| e.to_string())?;
                            let conn = lock.as_ref().ok_or("database is closed")?;
                            let mut stmt = conn.prepare_cached(&sql).map_err(|e| e.to_string())?;
                            let names = stmt
                                .column_names()
                                .iter()
                                .map(|s| s.to_string())
                                .collect::<Vec<_>>();
                            let mut cursor =
                                stmt.query(params_from_iter(p)).map_err(|e| e.to_string())?;
                            let mut all = Vec::new();
                            while let Some(row) = cursor.next().map_err(|e| e.to_string())? {
                                let mut vals = Vec::new();
                                for i in 0..names.len() {
                                    vals.push(row.get(i).map_err(|e| e.to_string())?);
                                }
                                all.push(vals);
                                if one {
                                    break;
                                }
                            }
                            Ok::<_, String>((names, all))
                        })
                        .await;
                        cancellation.armed = false;
                        let (names, rows) = task
                            .map_err(mlua::Error::external)?
                            .map_err(mlua::Error::external)?;
                        if one {
                            if let Some(row) = rows.into_iter().next() {
                                Ok(Value::Table(row_table(&lua, &names, row)?))
                            } else {
                                Ok(Value::Nil)
                            }
                        } else {
                            let out = lua.create_table()?;
                            for (i, row) in rows.into_iter().enumerate() {
                                out.raw_set(i + 1, row_table(&lua, &names, row)?)?;
                            }
                            Ok(Value::Table(out))
                        }
                    }
                },
            )?,
        )?;
    }
    let state = database.clone();
    db.set(
        "transaction",
        lua.create_async_function(move |lua, (_self, steps): (Table, Table)| {
            let state = state.clone();
            async move {
                let mut batch = Vec::new();
                for step in steps.sequence_values::<Table>() {
                    let step = step?;
                    batch.push((
                        step.get::<String>("sql")?,
                        params(step.get("params")?)?,
                        step.get::<Option<u64>>("expect_changes")?,
                    ));
                }
                let mut cancellation = acquire(&state).await;
                let permit = cancellation.permit.clone();
                let worker = state.clone();
                let task = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let mut lock = worker.connection.lock().map_err(|e| e.to_string())?;
                    let conn = lock.as_mut().ok_or("database is closed")?;
                    conn.flush_prepared_statement_cache();
                    let tx = conn.transaction().map_err(|e| e.to_string())?;
                    // Deny transaction-control statements in the batch while allowing rusqlite's own BEGIN/COMMIT.
                    tx.authorizer(Some(|ctx: rusqlite::hooks::AuthContext<'_>| {
                        match ctx.action {
                            rusqlite::hooks::AuthAction::Transaction { .. }
                            | rusqlite::hooks::AuthAction::Savepoint { .. } => {
                                rusqlite::hooks::Authorization::Deny
                            }
                            _ => rusqlite::hooks::Authorization::Allow,
                        }
                    }))
                    .map_err(|e| e.to_string())?;
                    let result = (|| {
                        let mut counts = Vec::new();
                        for (sql, p, expected) in batch {
                            let n = tx
                                .prepare_cached(&sql)
                                .and_then(|mut stmt| stmt.execute(params_from_iter(p)))
                                .map_err(|e| e.to_string())?;
                            if let Some(expected) = expected {
                                if expected != n as u64 {
                                    return Err(format!(
                                        "expect_changes mismatch: expected {expected}, got {n}"
                                    ));
                                }
                            }
                            counts.push(n);
                        }
                        Ok::<_, String>(counts)
                    })();
                    tx.authorizer(
                        None::<
                            fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization,
                        >,
                    )
                    .map_err(|e| e.to_string())?;
                    tx.flush_prepared_statement_cache();
                    match result {
                        Ok(counts) => {
                            tx.commit().map_err(|e| e.to_string())?;
                            Ok(counts)
                        }
                        Err(err) => Err(err),
                    }
                })
                .await;
                cancellation.armed = false;
                let counts = task
                    .map_err(mlua::Error::external)?
                    .map_err(mlua::Error::external)?;
                lua.to_value(&counts)
            }
        })?,
    )?;
    let state = database;
    db.set(
        "close",
        lua.create_async_function(move |_lua, (_self,): (Table,)| {
            let state = state.clone();
            async move {
                let mut cancellation = acquire(&state).await;
                let permit = cancellation.permit.clone();
                let worker = state.clone();
                let task = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    if let Ok(mut lock) = worker.connection.lock() {
                        *lock = None;
                    }
                })
                .await;
                cancellation.armed = false;
                task.map_err(mlua::Error::external)?;
                Ok(())
            }
        })?,
    )?;
    Ok(db)
}

pub fn install(
    lua: &Lua,
    mote: &Table,
    root_for: impl Fn(&Lua) -> Option<PathBuf> + Send + Sync + 'static,
) -> mlua::Result<()> {
    let sqlite = lua.create_table()?;
    sqlite.set("NULL", Value::NULL)?;
    let root_for = Arc::new(root_for);
    sqlite.set(
        "open",
        lua.create_async_function(move |lua, filename: String| {
            let root = root_for(&lua);
            async move {
                let path = PathBuf::from(filename);
                let path = if path.is_absolute() {
                    path
                } else {
                    let root = root
                        .ok_or_else(|| {
                            mlua::Error::external("relative SQLite paths require a store root")
                        })?
                        .canonicalize()
                        .map_err(mlua::Error::external)?;
                    let candidate = root.join(path);
                    let parent = candidate
                        .parent()
                        .ok_or_else(|| mlua::Error::external("invalid SQLite path"))?
                        .canonicalize()
                        .map_err(mlua::Error::external)?;
                    if !parent.starts_with(&root) {
                        return Err(mlua::Error::external(
                            "relative SQLite path escapes the store root",
                        ));
                    }
                    let candidate = parent.join(
                        candidate
                            .file_name()
                            .ok_or_else(|| mlua::Error::external("invalid SQLite path"))?,
                    );
                    if candidate.exists()
                        && !candidate
                            .canonicalize()
                            .map_err(mlua::Error::external)?
                            .starts_with(&root)
                    {
                        return Err(mlua::Error::external(
                            "relative SQLite path escapes the store root",
                        ));
                    }
                    candidate
                };
                let conn = tokio::task::spawn_blocking(move || {
                    Connection::open(path).map_err(|e| e.to_string())
                })
                .await
                .map_err(mlua::Error::external)?
                .map_err(mlua::Error::external)?;
                let interrupt = conn.get_interrupt_handle();
                db_table(
                    &lua,
                    Arc::new(Database {
                        connection: Mutex::new(Some(conn)),
                        gate: Arc::new(tokio::sync::Mutex::new(())),
                        interrupt: Arc::new(interrupt),
                    }),
                )
            }
        })?,
    )?;
    mote.set("sqlite", sqlite)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    #[tokio::test]
    async fn values_batch_rollback_and_close() {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let lua = Lua::new();
        let mote = lua.create_table().unwrap();
        install(&lua, &mote, move |_| Some(root.clone())).unwrap();
        lua.globals().set("mote", mote).unwrap();
        let ok: bool = lua
            .load(
                r#"
                local db = mote.sqlite.open('test.db')
                assert(db:execute(
                    'create table t (id integer primary key, value text, n real, nullv text)',
                    {}
                ) == 0)
                db:execute('insert into t(value,n,nullv) values(?,?,?)', {
                    'hello', 2.5, mote.sqlite.NULL,
                })
                local row = db:query_one('select * from t where id=?', {1})
                assert(row.value == 'hello' and row.n == 2.5 and row.nullv == mote.sqlite.NULL)
                assert(db:query_one('select * from t where id=?', {10}) == nil)
                assert(not pcall(function()
                    db:transaction({
                        {sql='insert into t(value) values(?)', params={'rollback'}, expect_changes=1},
                        {sql='insert into t(value) values(?)', params={'bad'}, expect_changes=5},
                    })
                end))
                assert(#db:query('select * from t') == 1)
                local changes = db:transaction({
                    {sql='insert into t(value) values(?)', params={'committed'}, expect_changes=1},
                })
                assert(changes[1] == 1)
                assert(not pcall(function()
                    db:transaction({{sql='COMMIT'}})
                end))
                db:close()
                assert(not pcall(function() db:query('select 1') end))
                return true
                "#,
            )
            .eval_async()
            .await
            .unwrap();
        assert!(ok);
    }
    #[tokio::test]
    async fn interrupted_transaction_rolls_back_and_connection_is_reusable() {
        let (signal_tx, signal_rx) = tokio::sync::oneshot::channel();
        let mut signal_tx = Some(signal_tx);
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY)")
            .unwrap();
        connection
            .progress_handler(
                10_000,
                Some(move || {
                    if let Some(signal) = signal_tx.take() {
                        let _ = signal.send(());
                    }
                    false
                }),
            )
            .unwrap();
        let interrupt = connection.get_interrupt_handle();
        let database = Arc::new(Database {
            connection: Mutex::new(Some(connection)),
            gate: Arc::new(tokio::sync::Mutex::new(())),
            interrupt: Arc::new(interrupt),
        });
        let lua = Lua::new();
        let db = db_table(&lua, database).unwrap();
        lua.globals().set("db", db.clone()).unwrap();
        let transaction: mlua::Function = lua
            .load(
                r#"
                return function()
                    db:transaction({
                        {sql='INSERT INTO t VALUES(1)', expect_changes=1},
                        {
                            sql=[[
                                WITH RECURSIVE n(x) AS (
                                    VALUES(1)
                                    UNION ALL
                                    SELECT x + 1 FROM n WHERE x < 100000000
                                )
                                INSERT INTO t SELECT sum(x) FROM n
                            ]],
                            expect_changes=1,
                        },
                    })
                end
                "#,
            )
            .eval()
            .unwrap();
        let running = tokio::spawn(async move { transaction.call_async::<mlua::Value>(()).await });

        tokio::time::timeout(std::time::Duration::from_secs(5), signal_rx)
            .await
            .expect("SQLite progress handler did not observe step two")
            .expect("progress signal sender dropped");
        running.abort();
        assert!(running.await.unwrap_err().is_cancelled());

        let query_one: mlua::Function = db.get("query_one").unwrap();
        let row: Table = query_one
            .call_async((
                db.clone(),
                "SELECT count(*) AS count FROM t".to_string(),
                None::<Table>,
            ))
            .await
            .unwrap();
        assert_eq!(row.get::<i64>("count").unwrap(), 0);
        let execute: mlua::Function = db.get("execute").unwrap();
        assert_eq!(
            execute
                .call_async::<usize>((
                    db.clone(),
                    "INSERT INTO t VALUES(7)".to_string(),
                    None::<Table>
                ))
                .await
                .unwrap(),
            1
        );
        let row: Table = query_one
            .call_async((
                db.clone(),
                "SELECT count(*) AS count FROM t".to_string(),
                None::<Table>,
            ))
            .await
            .unwrap();
        assert_eq!(row.get::<i64>("count").unwrap(), 1);
    }

    #[tokio::test]
    async fn concurrent_calls_serialize_and_paths_are_scoped() {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let lua = Lua::new();
        let mote = lua.create_table().unwrap();
        install(&lua, &mote, move |_| Some(root.clone())).unwrap();
        lua.globals().set("mote", mote).unwrap();
        let db: Table = lua
            .load(
                r#"
                local db = mote.sqlite.open('inside.db')
                db:execute('create table t (n integer)', {})
                return db
                "#,
            )
            .eval_async()
            .await
            .unwrap();
        let execute: mlua::Function = db.get("execute").unwrap();
        let p1 = lua.create_sequence_from([1]).unwrap();
        let p2 = lua.create_sequence_from([2]).unwrap();
        let (a, b) = tokio::join!(
            execute.call_async::<usize>((
                db.clone(),
                "insert into t values(?)".to_string(),
                Some(p1)
            )),
            execute.call_async::<usize>((
                db.clone(),
                "insert into t values(?)".to_string(),
                Some(p2)
            ))
        );
        assert_eq!(a.unwrap(), 1);
        assert_eq!(b.unwrap(), 1);
        let count: usize = db
            .get::<mlua::Function>("query")
            .unwrap()
            .call_async::<Table>((db.clone(), "select n from t".to_string(), None::<Table>))
            .await
            .unwrap()
            .raw_len();
        assert_eq!(count, 2);
        let query: mlua::Function = db.get("query").unwrap();
        let cancelled_db = db.clone();
        let running = tokio::spawn(async move {
            query
                .call_async::<Table>((
                    cancelled_db,
                    "WITH RECURSIVE n(x) AS (\
                         VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<100000000\
                     ) SELECT sum(x) FROM n"
                        .to_string(),
                    None::<Table>,
                ))
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        running.abort();
        let _ = running.await;
        let still_usable: Table = db
            .get::<mlua::Function>("query")
            .unwrap()
            .call_async::<Table>((db.clone(), "select 1 as ok".to_string(), None::<Table>))
            .await
            .unwrap();
        assert_eq!(still_usable.raw_len(), 1);
        let err = lua
            .load(
                r#"
                return mote.sqlite.open('../outside.db')
                "#,
            )
            .eval_async::<Table>()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("escapes"));
        db.get::<mlua::Function>("close")
            .unwrap()
            .call_async::<()>((db,))
            .await
            .unwrap();
    }
}
