
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::timeutil::now_rfc3339;

const MAX_STRING: usize = 512;
const SENSITIVE_KEYS: &[&str] = &["token", "password", "secret", "authorization", "api_key", "apikey"];

#[derive(Debug, Clone, Default, Serialize)]
pub struct AuditEntry {
    pub ts: String,
    pub seq: u64,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

impl AuditEntry {
    pub fn event(kind: &str) -> Self {
        Self { event: kind.to_string(), ..Default::default() }
    }
}

pub struct AuditLog {
    path: PathBuf,
    file: Mutex<File>,
    seq: AtomicU64,
}

impl AuditLog {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self { path: path.to_path_buf(), file: Mutex::new(file), seq: AtomicU64::new(0) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record(&self, mut entry: AuditEntry) {
        entry.ts = now_rfc3339();
        entry.seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        entry.args = entry.args.as_ref().map(redact);
        if let Some(d) = entry.detail.take() {
            entry.detail = Some(truncate(&d, 2 * MAX_STRING));
        }
        let mut line = match serde_json::to_string(&entry) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("deskd: audit serialization failed: {e}");
                return;
            }
        };
        line.push('\n');
        let mut f = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = f.write_all(line.as_bytes()).and_then(|_| f.flush()) {
            eprintln!("deskd: audit write failed: {e}");
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max).collect();
        format!("{head}...[{} chars total]", s.chars().count())
    }
}

pub fn redact(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, val) in m {
                let lk = k.to_ascii_lowercase();
                if SENSITIVE_KEYS.iter().any(|s| lk.contains(s)) {
                    out.insert(k.clone(), Value::String("[redacted]".into()));
                } else {
                    out.insert(k.clone(), redact(val));
                }
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(redact).collect()),
        Value::String(s) => Value::String(truncate(s, MAX_STRING)),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_path(name: &str) -> PathBuf {
        let dir = crate::test_tmp().join(format!("deskd-audit-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn appends_one_json_object_per_line() {
        let p = temp_path("a.jsonl");
        let log = AuditLog::open(&p).unwrap();
        let mut e = AuditEntry::event("tool_call");
        e.tool = Some("screenshot".into());
        e.decision = Some("allow".into());
        log.record(e);
        log.record(AuditEntry::event("paused"));
        let text = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["seq"], 1);
        assert_eq!(lines[0]["tool"], "screenshot");
        assert_eq!(lines[1]["seq"], 2);
        assert_eq!(lines[1]["event"], "paused");
        assert!(lines[1].get("tool").is_none());
        assert!(lines[0]["ts"].as_str().unwrap().ends_with('Z'));
    }

    #[test]
    fn reopening_appends_instead_of_truncating() {
        let p = temp_path("b.jsonl");
        AuditLog::open(&p).unwrap().record(AuditEntry::event("start"));
        AuditLog::open(&p).unwrap().record(AuditEntry::event("start"));
        assert_eq!(std::fs::read_to_string(&p).unwrap().lines().count(), 2);
    }

    #[test]
    fn redacts_secrets_and_truncates() {
        let long = "x".repeat(2000);
        let v = json!({
            "text": long,
            "Authorization": "Bearer abc",
            "nested": {"api_key": "k", "ok": 1},
            "list": [{"password": "p"}]
        });
        let r = redact(&v);
        assert_eq!(r["Authorization"], "[redacted]");
        assert_eq!(r["nested"]["api_key"], "[redacted]");
        assert_eq!(r["nested"]["ok"], 1);
        assert_eq!(r["list"][0]["password"], "[redacted]");
        let t = r["text"].as_str().unwrap();
        assert!(t.len() < 600 && t.contains("2000 chars total"));
    }

    #[test]
    fn token_never_reaches_the_file() {
        let p = temp_path("c.jsonl");
        let log = AuditLog::open(&p).unwrap();
        let secret = "0123456789abcdef-secret-token";
        let mut e = AuditEntry::event("tool_call");
        e.args = Some(json!({"token": secret, "headers": {"authorization": format!("Bearer {secret}")}}));
        log.record(e);
        assert!(!std::fs::read_to_string(&p).unwrap().contains(secret));
    }
}
