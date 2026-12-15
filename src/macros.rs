
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_STEPS: usize = 200;
pub const MAX_DELAY_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroStep {
    pub tool: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub delay_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Macro {
    pub name: String,
    pub created: String,
    pub steps: Vec<MacroStep>,
}

pub fn is_meta_tool(tool: &str) -> bool {
    tool == "status" || tool.starts_with("macro_") || tool.starts_with("events_")
}

pub fn valid_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(format!("macro name {name:?} must be 1-64 characters of A-Z, a-z, 0-9, - and _"));
    }
    Ok(())
}

pub struct Recorder {
    pub name: String,
    pub steps: Vec<MacroStep>,
    last: Instant,
}

impl Recorder {
    pub fn new(name: &str) -> Self {
        Self { name: name.to_string(), steps: Vec::new(), last: Instant::now() }
    }

    pub fn push(&mut self, tool: &str, arguments: &Value) -> bool {
        if self.steps.len() >= MAX_STEPS {
            return false;
        }
        let delay = (self.last.elapsed().as_millis() as u64).min(MAX_DELAY_MS);
        self.last = Instant::now();
        let delay_ms = if self.steps.is_empty() { 0 } else { delay };
        self.steps.push(MacroStep { tool: tool.to_string(), arguments: arguments.clone(), delay_ms });
        true
    }
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str) -> Result<PathBuf, String> {
        valid_name(name)?;
        Ok(self.dir.join(format!("{name}.json")))
    }

    pub fn save(&self, m: &Macro) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.dir).map_err(|e| format!("cannot create {}: {e}", self.dir.display()))?;
        let p = self.path(&m.name)?;
        let text = serde_json::to_string_pretty(m).map_err(|e| e.to_string())?;
        fs::write(&p, text).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
        Ok(p)
    }

    pub fn load(&self, name: &str) -> Result<Macro, String> {
        let p = self.path(name)?;
        let text = fs::read_to_string(&p).map_err(|_| format!("no macro named {name:?}"))?;
        let m: Macro = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
        if m.steps.len() > MAX_STEPS {
            return Err(format!("macro {name:?} has more than {MAX_STEPS} steps"));
        }
        if let Some(s) = m.steps.iter().find(|s| is_meta_tool(&s.tool)) {
            return Err(format!("macro {name:?} contains {:?}, which cannot run inside a macro", s.tool));
        }
        Ok(m)
    }

    pub fn list(&self) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        if let Ok(rd) = fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) != Some("json") {
                    continue;
                }
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
                if let Ok(m) = self.load(stem) {
                    out.push((m.name, m.steps.len()));
                }
            }
        }
        out.sort();
        out
    }

    pub fn delete(&self, name: &str) -> Result<(), String> {
        let p = self.path(name)?;
        fs::remove_file(&p).map_err(|_| format!("no macro named {name:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_are_restricted() {
        assert!(valid_name("open-notes_2").is_ok());
        for bad in ["", "../x", "a b", "x.json", &"a".repeat(65)] {
            assert!(valid_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn store_round_trip_and_validation() {
        let dir = crate::test_tmp().join(format!("deskd-macro-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(dir.clone());
        let mut r = Recorder::new("demo");
        assert!(r.push("mouse_move", &json!({"x": 1, "y": 2})));
        assert!(r.push("list_windows", &json!({})));
        assert_eq!(r.steps[0].delay_ms, 0);
        let m = Macro { name: r.name.clone(), created: "now".into(), steps: r.steps.clone() };
        store.save(&m).unwrap();
        assert_eq!(store.load("demo").unwrap(), m);
        assert_eq!(store.list(), vec![("demo".to_string(), 2)]);
        fs::write(dir.join("evil.json"), r#"{"name":"evil","created":"x","steps":[{"tool":"macro_run","arguments":{"name":"evil"}}]}"#).unwrap();
        assert!(store.load("evil").unwrap_err().contains("cannot run inside a macro"));
        assert!(store.load("../evil").is_err());
        store.delete("demo").unwrap();
        assert!(store.load("demo").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recorder_caps_steps() {
        let mut r = Recorder::new("big");
        for _ in 0..MAX_STEPS {
            assert!(r.push("cursor_position", &json!({})));
        }
        assert!(!r.push("cursor_position", &json!({})));
    }
}
