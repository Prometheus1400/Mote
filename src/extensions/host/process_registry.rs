//! Process handles and Lua callbacks for one host.

use std::collections::BTreeMap;
use std::sync::Mutex;

use mlua::Value;

use crate::extensions::process::Process;

struct ProcessEntry {
    process: Process,
    callbacks: BTreeMap<&'static str, Value>,
}

/// Processes that run, or whose listeners are still being called.
#[derive(Default)]
pub(super) struct ProcessRegistry {
    entries: Mutex<BTreeMap<(String, String), ProcessEntry>>,
}

impl ProcessRegistry {
    pub(super) fn start<T>(
        &self,
        key: (String, String),
        callbacks: BTreeMap<&'static str, Value>,
        launch: impl FnOnce() -> anyhow::Result<T>,
        process_of: impl FnOnce(&T) -> &Process,
    ) -> anyhow::Result<T> {
        // Hold the lock through insertion so the first callback finds its entry.
        let mut entries = self.entries.lock().unwrap();
        let started = launch()?;
        entries.insert(
            key,
            ProcessEntry {
                process: process_of(&started).clone(),
                callbacks,
            },
        );
        Ok(started)
    }

    pub(super) fn callback(&self, key: &(String, String), name: &str) -> Option<Value> {
        self.entries
            .lock()
            .unwrap()
            .get(key)?
            .callbacks
            .get(name)
            .cloned()
    }

    pub(super) fn remove(&self, key: &(String, String)) {
        self.entries.lock().unwrap().remove(key);
    }

    pub(super) fn take_running(&self) -> Vec<Process> {
        std::mem::take(&mut *self.entries.lock().unwrap())
            .into_values()
            .map(|entry| entry.process)
            .collect()
    }
}
