use crate::{registry::Registry, store::Store};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use serde_json::{Value, json};
use std::{sync::Mutex, time::Duration};
use tokio::sync::{mpsc, watch};

const QUIET: Duration = Duration::from_secs(5);

pub struct Runtime {
    pub applied: Mutex<Option<Value>>,
    pub changes: watch::Sender<()>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            applied: Mutex::new(None),
            changes: watch::channel(()).0,
        }
    }
}

impl Runtime {
    pub fn publish(&self, raw: Value) {
        let mut applied = self.applied.lock().unwrap();
        if let Some(old) = applied.as_ref()
            && (old["categories"] != raw["categories"] || old["skills"] != raw["skills"])
        {
            self.changes.send_replace(());
        }
        *applied = Some(raw);
    }
}

impl Store {
    // Reads can use the last valid snapshot. Edits always load the actual file.
    pub fn catalog(&self) -> Result<(Value, Registry), String> {
        self.load().or_else(|error| {
            let raw = self.runtime.applied.lock().unwrap().clone().ok_or(error)?;
            let reg = Registry::parse(&raw)?;
            Ok((raw, reg))
        })
    }

    pub fn start_watching(&self) {
        let store = self.clone();
        let path = self.path();
        let (tx, mut rx) = mpsc::channel(1);
        let watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            if result.is_err()
                || result.is_ok_and(|event| {
                    event.need_rescan()
                        || (!matches!(event.kind, EventKind::Access(_))
                            && event.paths.iter().any(|p| p == &path))
                })
            {
                let _ = tx.try_send(());
            }
        })
        .and_then(|mut watcher| {
            watcher.watch(&self.base, RecursiveMode::NonRecursive)?;
            Ok(watcher)
        });
        tokio::spawn(async move {
            let _watcher = watcher.map_err(|_| {
                crate::diagnostics::record(json!({"event":"config_watch_unavailable"}));
            });
            let mut first = true;
            loop {
                let s = store.clone();
                let result = tokio::task::spawn_blocking(move || s.refresh(None, !first)).await;
                match result {
                    Ok(Ok(v)) if v.is_null() => (),
                    Ok(Ok(v)) => crate::diagnostics::record(json!({"event":"config_refreshed",
                        "written":v["written"],"warnings":v["warnings"].as_array().map(Vec::len)})),
                    _ => crate::diagnostics::record(json!({"event":"config_refresh_failed"})),
                }
                first = false;
                // Recover from dropped events or a filesystem without notifications.
                if _watcher.is_err() {
                    tokio::time::sleep(QUIET).await;
                } else if let Ok(Some(())) =
                    tokio::time::timeout(Duration::from_secs(60), rx.recv()).await
                {
                    while let Ok(Some(())) = tokio::time::timeout(QUIET, rx.recv()).await {}
                }
            }
        });
    }
}
