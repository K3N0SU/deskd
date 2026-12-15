
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::control::Control;
use crate::platform::{Platform, WindowInfo};

pub const KINDS: &[&str] = &["window_opened", "window_closed", "focus_changed", "title_changed"];
const QUEUE_MAX: usize = 500;
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub seq: u64,
    pub ts: String,
    pub kind: String,
    pub window_id: u64,
    pub title: String,
    pub process: String,
}

pub type Sink = Box<dyn Fn(Value) + Send + Sync>;

#[derive(Default)]
struct Inner {
    kinds: BTreeSet<String>,
    queue: VecDeque<Event>,
    dropped: u64,
}

pub struct EventHub {
    inner: Mutex<Inner>,
    ready: Condvar,
    seq: AtomicU64,
    running: AtomicBool,
    sink: Mutex<Option<Sink>>,
}

#[derive(Clone)]
struct Snap {
    title: String,
    process: String,
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

impl EventHub {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            ready: Condvar::new(),
            seq: AtomicU64::new(1),
            running: AtomicBool::new(false),
            sink: Mutex::new(None),
        }
    }

    pub fn set_sink(&self, sink: Sink) {
        *self.sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    }

    pub fn subscribed(&self) -> Vec<String> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).kinds.iter().cloned().collect()
    }

    pub fn subscribe(self: &Arc<Self>, kinds: &[String], platform: Arc<dyn Platform>, control: Arc<Control>) -> Vec<String> {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.kinds.extend(kinds.iter().cloned());
        }
        if !self.running.swap(true, Ordering::SeqCst) {
            let hub = self.clone();
            thread::Builder::new()
                .name("deskd-events".into())
                .spawn(move || hub.watch(platform, control))
                .expect("spawn event watcher");
        }
        self.subscribed()
    }

    pub fn unsubscribe(&self, kinds: &[String]) -> Vec<String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if kinds.is_empty() {
            g.kinds.clear();
        } else {
            for k in kinds {
                g.kinds.remove(k);
            }
        }
        g.kinds.iter().cloned().collect()
    }

    pub fn poll(&self, max: usize, wait: Duration) -> (Vec<Event>, u64) {
        let deadline = Instant::now() + wait;
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        while g.queue.is_empty() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            g = self.ready.wait_timeout(g, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
        }
        let n = max.min(g.queue.len());
        let out: Vec<Event> = g.queue.drain(..n).collect();
        let dropped = std::mem::take(&mut g.dropped);
        (out, dropped)
    }

    pub fn emit(&self, kind: &str, window_id: u64, title: &str, process: &str) {
        let ev = Event {
            seq: self.seq.fetch_add(1, Ordering::SeqCst),
            ts: crate::timeutil::now_rfc3339(),
            kind: kind.to_string(),
            window_id,
            title: title.to_string(),
            process: process.to_string(),
        };
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !g.kinds.contains(kind) {
                return;
            }
            if g.queue.len() >= QUEUE_MAX {
                g.queue.pop_front();
                g.dropped += 1;
            }
            g.queue.push_back(ev.clone());
        }
        self.ready.notify_all();
        if let Some(sink) = self.sink.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            sink(json!({"jsonrpc": "2.0", "method": "notifications/deskd/event", "params": ev}));
        }
    }

    fn snapshot(platform: &dyn Platform) -> Option<(HashMap<u64, Snap>, Option<u64>)> {
        let wins: Vec<WindowInfo> = platform.list_windows().ok()?;
        let map = wins.into_iter().map(|w| (w.id, Snap { title: w.title, process: w.process })).collect();
        Some((map, platform.foreground_window()))
    }

    fn diff(&self, old: &(HashMap<u64, Snap>, Option<u64>), new: &(HashMap<u64, Snap>, Option<u64>)) {
        let mut opened: Vec<_> = new.0.iter().filter(|(id, _)| !old.0.contains_key(id)).collect();
        opened.sort_by_key(|(id, _)| **id);
        for (id, s) in opened {
            self.emit("window_opened", *id, &s.title, &s.process);
        }
        let mut closed: Vec<_> = old.0.iter().filter(|(id, _)| !new.0.contains_key(id)).collect();
        closed.sort_by_key(|(id, _)| **id);
        for (id, s) in closed {
            self.emit("window_closed", *id, &s.title, &s.process);
        }
        for (id, s) in &new.0 {
            if let Some(o) = old.0.get(id) {
                if o.title != s.title {
                    self.emit("title_changed", *id, &s.title, &s.process);
                }
            }
        }
        if new.1 != old.1 {
            if let Some(fg) = new.1 {
                let s = new.0.get(&fg).cloned().unwrap_or(Snap { title: String::new(), process: String::new() });
                self.emit("focus_changed", fg, &s.title, &s.process);
            }
        }
    }

    fn watch(self: Arc<Self>, platform: Arc<dyn Platform>, control: Arc<Control>) {
        let mut last = Self::snapshot(platform.as_ref());
        loop {
            thread::sleep(POLL_INTERVAL);
            if self.inner.lock().unwrap_or_else(|e| e.into_inner()).kinds.is_empty() {
                self.running.store(false, Ordering::SeqCst);
                return;
            }
            if control.is_paused() {
                last = None;
                continue;
            }
            let now = Self::snapshot(platform.as_ref());
            if let (Some(a), Some(b)) = (&last, &now) {
                self.diff(a, b);
            }
            if now.is_some() {
                last = now;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(ws: &[(u64, &str)], fg: Option<u64>) -> (HashMap<u64, Snap>, Option<u64>) {
        (ws.iter().map(|(id, t)| (*id, Snap { title: t.to_string(), process: "p.exe".into() })).collect(), fg)
    }

    #[test]
    fn diff_emits_only_subscribed_kinds() {
        let hub = EventHub::new();
        hub.inner.lock().unwrap().kinds.extend(["window_opened".to_string(), "focus_changed".to_string(), "window_closed".to_string(), "title_changed".to_string()]);
        let a = snap(&[(1, "One"), (2, "Two")], Some(1));
        let b = snap(&[(1, "One!"), (3, "Three")], Some(3));
        hub.diff(&a, &b);
        let (evs, dropped) = hub.poll(100, Duration::ZERO);
        assert_eq!(dropped, 0);
        let got: Vec<(String, u64)> = evs.iter().map(|e| (e.kind.clone(), e.window_id)).collect();
        assert_eq!(
            got,
            [
                ("window_opened".to_string(), 3),
                ("window_closed".to_string(), 2),
                ("title_changed".to_string(), 1),
                ("focus_changed".to_string(), 3)
            ]
        );
        hub.unsubscribe(&["title_changed".to_string()]);
        hub.diff(&a, &b);
        let (evs, _) = hub.poll(100, Duration::ZERO);
        assert!(evs.iter().all(|e| e.kind != "title_changed"));
        assert_eq!(evs.len(), 3);
    }

    #[test]
    fn queue_is_bounded_and_sink_receives_notifications() {
        let hub = EventHub::new();
        hub.inner.lock().unwrap().kinds.insert("focus_changed".into());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        hub.set_sink(Box::new(move |v| s2.lock().unwrap().push(v)));
        for i in 0..(QUEUE_MAX as u64 + 5) {
            hub.emit("focus_changed", i, "t", "p");
        }
        hub.emit("window_opened", 1, "not subscribed", "p");
        let (evs, dropped) = hub.poll(10_000, Duration::ZERO);
        assert_eq!(evs.len(), QUEUE_MAX);
        assert_eq!(dropped, 5);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), QUEUE_MAX + 5);
        assert_eq!(seen[0]["method"], "notifications/deskd/event");
        assert_eq!(seen[0]["params"]["kind"], "focus_changed");
    }

    #[test]
    fn poll_waits_for_an_event() {
        let hub = Arc::new(EventHub::new());
        hub.inner.lock().unwrap().kinds.insert("window_opened".into());
        let h2 = hub.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            h2.emit("window_opened", 9, "late", "p");
        });
        let start = Instant::now();
        let (evs, _) = hub.poll(5, Duration::from_secs(5));
        t.join().unwrap();
        assert_eq!(evs.len(), 1);
        assert!(start.elapsed() < Duration::from_secs(4));
    }
}
