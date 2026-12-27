//! In-memory HTTP activity. The renderer never runs on the request thread.
#[cfg(windows)]
pub(crate) mod processes;

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

type Key = (String, String);

#[derive(Clone, Default)]
pub(crate) struct Row {
    pub(crate) order: u64,
    pub(crate) time: String,
    pub(crate) ok: u64,
    pub(crate) errors: u64,
    pub(crate) running: u64,

    pub(crate) last: Option<Duration>,
    pub(crate) total: Duration,
    pub(crate) timed: u64,
}
#[derive(Clone, Default)]
pub(crate) struct State {
    pub(crate) rows: HashMap<Key, Row>,
    totals: Row,
    pub(crate) sequence: u64,
    pub(crate) hits: u64,
    pub(crate) misses: u64,
    pub(crate) last_known: u64,
    pub(crate) resources: String,
    integrations: Option<usize>,
}
impl Row {
    fn finish(&mut self, error: bool, duration: Option<Duration>) {
        self.running -= 1;
        if error {
            self.errors += 1
        } else {
            self.ok += 1
        }
        self.last = duration;
        if let Some(duration) = duration {
            self.total += duration;
            self.timed += 1;
        }
    }
}

impl State {
    fn touch(&mut self, keys: &[Key], mut change: impl FnMut(&mut Row)) {
        self.sequence += 1;
        let time = jiff::Timestamp::now().strftime("%H:%M:%S").to_string();
        change(&mut self.totals);
        for key in keys {
            let row = self.rows.get_mut(key).unwrap();
            row.order = self.sequence;
            row.time.clone_from(&time);
            change(row);
        }
    }

    fn begin(&mut self, targets: impl IntoIterator<Item = Key>) -> Vec<Key> {
        let mut keys = Vec::new();
        let mut overflow = false;
        for mut key in targets {
            if self.rows.len() >= 1024 && !self.rows.contains_key(&key) {
                if overflow {
                    continue;
                }
                overflow = true;
                key = (String::new(), "other".into());
            }
            self.rows.entry(key.clone()).or_default();
            keys.push(key);
        }
        if overflow {
            keys.sort_unstable();
            keys.dedup();
        }
        self.touch(&keys, |row| row.running += 1);
        keys
    }
    fn finish(&mut self, keys: &[Key], error: bool, duration: Option<Duration>) {
        self.touch(keys, |row| row.finish(error, duration));
    }
}

static PANEL: OnceLock<Mutex<State>> = OnceLock::new();
pub fn active() -> bool {
    PANEL.get().is_some()
}
fn update(f: impl FnOnce(&mut State)) {
    if let Some(state) = PANEL.get() {
        f(&mut state.lock().unwrap());
    }
}
pub fn cache(event: &str) {
    update(|s| match event {
        "cache.hit" => s.hits += 1,
        "cache.miss" => s.misses += 1,
        "cache.last_known" => s.last_known += 1,
        _ => {}
    })
}

pub struct Activity(Option<(Vec<Key>, Instant)>);
pub fn begin(name: &str) -> Activity {
    begin_targets(|| [(String::new(), name.to_owned())])
}
pub fn begin_targets<T: IntoIterator<Item = Key>>(targets: impl FnOnce() -> T) -> Activity {
    let mut op = Activity(None);
    if active() {
        let keys = targets();
        update(|s| op.0 = Some((s.begin(keys), Instant::now())));
    }
    op
}
impl Activity {
    pub fn end(mut self, error: bool) {
        self.finish(error)
    }
    fn finish(&mut self, error: bool) {
        if let Some((keys, t)) = self.0.take() {
            update(|s| s.finish(&keys, error, Some(t.elapsed())))
        }
    }
}
impl Drop for Activity {
    fn drop(&mut self) {
        self.finish(true)
    }
}
pub fn event(name: &str, error: bool) {
    update(|s| {
        let keys = s.begin([(String::new(), name.to_owned())]);
        s.finish(&keys, error, None)
    })
}

#[cfg(windows)]
pub fn sample(hub: &crate::hub::Hub) {
    if let Ok((ram, count, summary)) = processes::snapshot(hub) {
        if active() {
            let integrations = hub
                .profile
                .registrations()
                .ok()
                .map(|servers| servers.len());
            update(|s| {
                s.resources = summary;
                s.integrations = integrations;
            })
        } else {
            eprintln!(
                "{} STATS http_ram={:.1}MiB launcher_processes={count}",
                jiff::Timestamp::now().strftime("%H:%M:%SZ"),
                ram as f64 / 1048576.
            )
        }
    }
}

pub(crate) fn duration(ms: f64) -> String {
    if ms >= 1000. {
        format!("{:.1}s", ms / 1000.)
    } else {
        format!("{ms:.0}ms")
    }
}
impl Row {
    pub(crate) fn average(&self) -> Duration {
        self.total.div_f64(self.timed.max(1) as f64)
    }
}
impl State {
    pub fn summary(&self) -> String {
        let (ok, err, active) = (self.totals.ok, self.totals.errors, self.totals.running);
        let avg = duration(self.totals.average().as_secs_f64() * 1000.);
        let n = self
            .integrations
            .map_or_else(|| "-".into(), |v| v.to_string());
        format!(
            "Events     {ok} OK       {err} errors       {active} running       Average   {avg}       Integrations   {n}"
        )
    }
}
pub fn snapshot() -> State {
    PANEL.get().unwrap().lock().unwrap().clone()
}
pub fn start(port: u16, hub: crate::hub::Hub) -> Option<tokio::sync::oneshot::Receiver<()>> {
    #[cfg(windows)]
    if !crate::headless() {
        PANEL.get_or_init(Default::default);
        return Some(crate::gui::start(port, hub));
    }
    let _ = (port, hub);
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_calls_and_events() {
        let mut s = State::default();
        let a = ("a".to_owned(), "get_tools".to_owned());
        let b = ("b".to_owned(), "get_tools".to_owned());
        let batch = s.begin([a.clone(), b.clone()]);
        let single = s.begin([a.clone()]);
        assert_eq!(s.totals.running, 2);
        s.finish(&batch, false, Some(Duration::from_millis(40)));
        assert_eq!(s.rows[&a].running, 1);
        assert_eq!(s.rows[&a].order, s.rows[&b].order);
        let http = s.begin([(String::new(), "HTTP 401".into())]);
        s.finish(&http, true, None);
        s.finish(&single, true, Some(Duration::from_millis(80)));
        let row = &s.rows[&a];
        assert_eq!((row.ok, row.errors, row.running), (1, 1, 0));
        assert_eq!(s.rows[&b].ok, 1);
        assert!(row.order > s.rows[&b].order);
        assert_eq!(row.average(), Duration::from_millis(60));
        assert_eq!((s.totals.ok, s.totals.errors, s.totals.running), (1, 2, 0));
        assert_eq!(s.totals.average(), Duration::from_millis(60));
    }
}
