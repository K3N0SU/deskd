
use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::tools::{ToolCall, TOOL_NAMES};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Ask,
    Deny(String),
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LaunchSection {
    pub allow: Vec<String>,
}

impl Default for LaunchSection {
    fn default() -> Self {
        Self { allow: vec!["notepad.exe".into(), "calc.exe".into(), "mspaint.exe".into()] }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShellSection {
    pub enabled: bool,
    pub timeout_secs: u64,
}

impl Default for ShellSection {
    fn default() -> Self {
        Self { enabled: false, timeout_secs: 30 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BucketConfig {
    pub per_second: f64,
    pub burst: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RateLimitSection {
    pub per_second: f64,
    pub burst: u32,
    pub tools: BTreeMap<String, BucketConfig>,
}

impl Default for RateLimitSection {
    fn default() -> Self {
        let mut tools = BTreeMap::new();
        tools.insert("type_text".into(), BucketConfig { per_second: 1.0, burst: 5 });
        tools.insert("launch_app".into(), BucketConfig { per_second: 0.2, burst: 2 });
        tools.insert("run_shell".into(), BucketConfig { per_second: 0.2, burst: 2 });
        Self { per_second: 10.0, burst: 30, tools }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConfirmSection {
    pub timeout_secs: u64,
}

impl Default for ConfirmSection {
    fn default() -> Self {
        Self { timeout_secs: 60 }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HotkeySection {
    pub kill_switch: String,
}

impl Default for HotkeySection {
    fn default() -> Self {
        Self { kill_switch: "ctrl+alt+shift+k".into() }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpSection {
    pub port: u16,
}

impl Default for HttpSection {
    fn default() -> Self {
        Self { port: 8765 }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub default: Decision,
    pub tools: BTreeMap<String, Decision>,
    pub launch: LaunchSection,
    pub shell: ShellSection,
    pub rate_limit: RateLimitSection,
    pub confirm: ConfirmSection,
    pub hotkey: HotkeySection,
    pub http: HttpSection,
    pub clients: BTreeMap<String, ClientScope>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ClientScope {
    pub tools: Vec<String>,
}

pub const DEFAULT_TOOL_DECISIONS: &[(&str, Decision)] = &[
    ("status", Decision::Allow),
    ("cursor_position", Decision::Allow),
    ("screenshot", Decision::Allow),
    ("list_windows", Decision::Allow),
    ("list_processes", Decision::Allow),
    ("ui_tree", Decision::Allow),
    ("ui_find", Decision::Allow),
    ("ui_wait", Decision::Allow),
    ("ui_element_at", Decision::Allow),
    ("list_monitors", Decision::Allow),
    ("screenshot_marks", Decision::Allow),
    ("ocr", Decision::Allow),
    ("macro_record_start", Decision::Allow),
    ("macro_record_stop", Decision::Allow),
    ("macro_list", Decision::Allow),
    ("events_subscribe", Decision::Allow),
    ("events_unsubscribe", Decision::Allow),
    ("events_poll", Decision::Allow),
    ("focus_window", Decision::Allow),
    ("move_window", Decision::Allow),
    ("resize_window", Decision::Allow),
    ("minimize_window", Decision::Allow),
    ("mouse_move", Decision::Allow),
    ("mouse_scroll", Decision::Allow),
    ("mouse_click", Decision::Ask),
    ("mouse_drag", Decision::Ask),
    ("type_text", Decision::Ask),
    ("key_combo", Decision::Ask),
    ("ui_click", Decision::Ask),
    ("ui_action", Decision::Ask),
    ("click_mark", Decision::Ask),
    ("macro_run", Decision::Ask),
    ("macro_delete", Decision::Ask),
    ("launch_app", Decision::Ask),
    ("clipboard_get", Decision::Ask),
    ("clipboard_set", Decision::Ask),
    ("run_shell", Decision::Deny),
];

impl Default for Policy {
    fn default() -> Self {
        Self {
            default: Decision::Ask,
            tools: DEFAULT_TOOL_DECISIONS.iter().map(|(n, d)| (n.to_string(), *d)).collect(),
            launch: LaunchSection::default(),
            shell: ShellSection::default(),
            rate_limit: RateLimitSection::default(),
            confirm: ConfirmSection::default(),
            hotkey: HotkeySection::default(),
            http: HttpSection::default(),
            clients: BTreeMap::new(),
        }
    }
}

pub const DEFAULT_POLICY_TOML: &str = r#"default = "ask"

[tools]
status = "allow"
cursor_position = "allow"
screenshot = "allow"
list_windows = "allow"
list_processes = "allow"
ui_tree = "allow"
ui_find = "allow"
ui_wait = "allow"
ui_element_at = "allow"
list_monitors = "allow"
screenshot_marks = "allow"
ocr = "allow"
macro_record_start = "allow"
macro_record_stop = "allow"
macro_list = "allow"
events_subscribe = "allow"
events_unsubscribe = "allow"
events_poll = "allow"
focus_window = "allow"
move_window = "allow"
resize_window = "allow"
minimize_window = "allow"
mouse_move = "allow"
mouse_scroll = "allow"
mouse_click = "ask"
mouse_drag = "ask"
type_text = "ask"
key_combo = "ask"
ui_click = "ask"
ui_action = "ask"
click_mark = "ask"
macro_run = "ask"
macro_delete = "ask"
launch_app = "ask"
clipboard_get = "ask"
clipboard_set = "ask"
run_shell = "deny"

[launch]
allow = ["notepad.exe", "calc.exe", "mspaint.exe"]

[shell]
enabled = false
timeout_secs = 30

[rate_limit]
per_second = 10.0
burst = 30

[rate_limit.tools]
type_text = { per_second = 1.0, burst = 5 }
launch_app = { per_second = 0.2, burst = 2 }
run_shell = { per_second = 0.2, burst = 2 }

[confirm]
timeout_secs = 60

[hotkey]
kill_switch = "ctrl+alt+shift+k"

[http]
port = 8765
"#;

impl Policy {
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let p: Policy = toml::from_str(text).map_err(|e| format!("invalid policy: {e}"))?;
        p.validate()?;
        Ok(p)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Self::from_toml(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn validate(&self) -> Result<(), String> {
        for name in self.tools.keys().chain(self.rate_limit.tools.keys()) {
            if !TOOL_NAMES.contains(&name.as_str()) {
                return Err(format!("unknown tool name {name:?} in policy"));
            }
        }
        let check = |what: &str, b: BucketConfig| {
            if !(b.per_second > 0.0 && b.per_second.is_finite()) || b.burst == 0 {
                Err(format!("{what}: per_second must be > 0 and burst >= 1"))
            } else {
                Ok(())
            }
        };
        check(
            "rate_limit",
            BucketConfig { per_second: self.rate_limit.per_second, burst: self.rate_limit.burst },
        )?;
        for (n, b) in &self.rate_limit.tools {
            check(&format!("rate_limit.tools.{n}"), *b)?;
        }
        for (client, scope) in &self.clients {
            if client.trim().is_empty() {
                return Err("clients: empty client name".into());
            }
            for t in &scope.tools {
                if !TOOL_NAMES.contains(&t.as_str()) {
                    return Err(format!("clients.{client:?}: unknown tool name {t:?}"));
                }
            }
        }
        if self.confirm.timeout_secs == 0 || self.confirm.timeout_secs > 3600 {
            return Err("confirm.timeout_secs must be between 1 and 3600".into());
        }
        if self.shell.timeout_secs == 0 || self.shell.timeout_secs > 3600 {
            return Err("shell.timeout_secs must be between 1 and 3600".into());
        }
        if !self.hotkey.kill_switch.trim().is_empty() {
            crate::keys::parse_combo(&self.hotkey.kill_switch)
                .map_err(|e| format!("hotkey.kill_switch: {e}"))?;
        }
        Ok(())
    }

    pub fn scope_for(&self, client: &str) -> Option<&ClientScope> {
        self.clients
            .iter()
            .find(|(k, _)| k.as_str() != "*" && k.eq_ignore_ascii_case(client))
            .map(|(_, v)| v)
            .or_else(|| self.clients.get("*"))
    }

    pub fn client_allows(&self, client: &str, tool: &str) -> bool {
        match self.scope_for(client) {
            Some(scope) => scope.tools.iter().any(|t| t == tool),
            None => true,
        }
    }

    pub fn decision_for(&self, tool: &str) -> Decision {
        self.tools.get(tool).copied().unwrap_or(self.default)
    }

    pub fn match_launch(&self, app: &str) -> Option<String> {
        let want = app.trim().to_ascii_lowercase();
        if want.is_empty() {
            return None;
        }
        self.launch.allow.iter().find_map(|entry| {
            let e = entry.to_ascii_lowercase();
            let file = Path::new(&e)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_default();
            let stem = Path::new(&e)
                .file_stem()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_default();
            (want == e || want == file || want == stem).then(|| entry.clone())
        })
    }

    pub fn evaluate(&self, call: &ToolCall) -> Verdict {
        let name = call.name();
        let base = self.decision_for(name);
        if base == Decision::Deny {
            return Verdict::Deny(format!("policy denies tool {name}"));
        }
        match call {
            ToolCall::RunShell { .. } if !self.shell.enabled => {
                return Verdict::Deny(
                    "run_shell is disabled ([shell] enabled = false in policy.toml)".into(),
                );
            }
            ToolCall::LaunchApp { app, .. } if self.match_launch(app).is_none() => {
                return Verdict::Deny(format!(
                    "{app:?} is not in the [launch] allow list in policy.toml"
                ));
            }
            _ => {}
        }
        match base {
            Decision::Allow => Verdict::Allow,
            Decision::Ask => Verdict::Ask,
            Decision::Deny => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolCall;

    fn launch(app: &str) -> ToolCall {
        ToolCall::LaunchApp { app: app.into(), args: vec![] }
    }

    #[test]
    fn default_file_matches_default_struct() {
        assert_eq!(Policy::from_toml(DEFAULT_POLICY_TOML).unwrap(), Policy::default());
    }

    #[test]
    fn every_tool_has_a_default_decision() {
        for t in TOOL_NAMES {
            assert!(Policy::default().tools.contains_key(*t), "missing default for {t}");
        }
    }

    #[test]
    fn per_tool_decisions_and_default() {
        let p = Policy::from_toml(
            "default = \"deny\"\n[tools]\nscreenshot = \"allow\"\ntype_text = \"ask\"\n",
        )
        .unwrap();
        assert_eq!(p.evaluate(&ToolCall::Screenshot { target: crate::tools::CaptureSpec::Screen, max_width: None, max_height: None }), Verdict::Allow);
        assert_eq!(
            p.evaluate(&ToolCall::TypeText { text: "x".into(), expect_window_id: None }),
            Verdict::Ask
        );
        assert!(matches!(p.evaluate(&ToolCall::ClipboardGet), Verdict::Deny(_)));
    }

    #[test]
    fn shell_requires_switch_even_when_allowed() {
        let mut p = Policy::default();
        p.tools.insert("run_shell".into(), Decision::Allow);
        let call = ToolCall::RunShell { command: "dir".into(), timeout_secs: None };
        assert!(matches!(p.evaluate(&call), Verdict::Deny(m) if m.contains("disabled")));
        p.shell.enabled = true;
        assert_eq!(p.evaluate(&call), Verdict::Allow);
        p.tools.insert("run_shell".into(), Decision::Deny);
        assert!(matches!(p.evaluate(&call), Verdict::Deny(_)));
    }

    #[test]
    fn launch_allowlist() {
        let mut p = Policy::default();
        p.launch.allow = vec!["notepad.exe".into(), r"C:\Tools\viewer.exe".into()];
        p.tools.insert("launch_app".into(), Decision::Allow);
        assert_eq!(p.evaluate(&launch("notepad")), Verdict::Allow);
        assert_eq!(p.evaluate(&launch("NOTEPAD.EXE")), Verdict::Allow);
        assert_eq!(p.match_launch("viewer").as_deref(), Some(r"C:\Tools\viewer.exe"));
        assert!(matches!(p.evaluate(&launch("cmd.exe")), Verdict::Deny(_)));
        assert!(matches!(p.evaluate(&launch("")), Verdict::Deny(_)));
        assert!(matches!(p.evaluate(&launch(r"C:\evil\notepad.exe")), Verdict::Deny(_)));
    }

    #[test]
    fn rejects_unknown_tools_and_bad_values() {
        assert!(Policy::from_toml("[tools]\nrun_shel = \"allow\"\n").is_err());
        assert!(Policy::from_toml("[tools]\nscreenshot = \"maybe\"\n").is_err());
        assert!(Policy::from_toml("[rate_limit]\nper_second = 0.0\n").is_err());
        assert!(Policy::from_toml("[hotkey]\nkill_switch = \"ctrl+nonsense\"\n").is_err());
        assert!(Policy::from_toml("unknown_key = 1\n").is_err());
        assert!(Policy::from_toml("[confirm]\ntimeout_secs = 0\n").is_err());
    }
}
