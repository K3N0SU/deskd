
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::audit::{AuditEntry, AuditLog};
use crate::confirm::{ConfirmOutcome, ConfirmRequest, Confirmer};
use crate::control::Control;
use crate::platform::Platform;
use crate::policy::{Policy, Verdict};
use crate::ratelimit::RateLimiter;
use crate::events::EventHub;
use crate::macros::{self, Macro, Recorder};
use crate::tools::{self, ExecContext, ParseError, Shared, ToolCall, ToolOutput};

pub const LEGACY_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
pub const MODERN_VERSIONS: &[&str] = &["2026-07-28"];
pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
pub const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const HEADER_MISMATCH: i64 = -32020;
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

const INSTRUCTIONS: &str = "deskd controls the local Windows desktop. Coordinates are physical screen pixels on the virtual desktop. \
Start with list_windows or screenshot. Screenshots are downscaled by default; convert image coordinates with the scale and origin in the reply. \
Prefer UI Automation (ui_find, ui_click, ui_action, or screenshot_marks + click_mark) over coordinate clicks; ocr finds text that has no UI element. Pass expect_window_id to type_text, key_combo and mouse_click so input cannot land in the wrong window. \
Some tools require the user to approve a dialog on the desktop; a refusal is final for that call, do not retry it in a loop. \
If deskd reports it is paused, the user pressed the kill switch: stop and ask the user.";

pub fn all_versions() -> Vec<&'static str> {
    MODERN_VERSIONS.iter().chain(LEGACY_VERSIONS.iter()).copied().collect()
}

#[derive(Debug, Default, Clone)]
pub struct Session {
    pub initialized: bool,
    pub protocol_version: Option<String>,
    pub client_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub body: Option<Value>,
    pub status: u16,
}

impl Reply {
    fn ok(body: Value) -> Self {
        Self { body: Some(body), status: 200 }
    }
    fn accepted() -> Self {
        Self { body: None, status: 202 }
    }
    fn error(id: Value, code: i64, message: impl Into<String>, data: Option<Value>, status: u16) -> Self {
        Self { body: Some(error_body(id, code, message, data)), status }
    }
}

pub fn error_body(id: Value, code: i64, message: impl Into<String>, data: Option<Value>) -> Value {
    let mut err = json!({"code": code, "message": message.into()});
    if let Some(d) = data {
        err["data"] = d;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": err})
}

pub fn modern_version(msg: &Value) -> Option<&str> {
    msg.get("params")?.get("_meta")?.get(META_PROTOCOL_VERSION)?.as_str()
}

pub struct ServerOptions {
    pub platform: Arc<dyn Platform>,
    pub policy: Policy,
    pub confirmer: Arc<dyn Confirmer>,
    pub control: Arc<Control>,
    pub audit: Option<Arc<AuditLog>>,
    pub status_extra: Value,
    pub macro_dir: Option<std::path::PathBuf>,
}

pub struct Server {
    platform: Arc<dyn Platform>,
    policy: Policy,
    limiter: RateLimiter,
    confirmer: Arc<dyn Confirmer>,
    control: Arc<Control>,
    audit: Option<Arc<AuditLog>>,
    status_extra: Value,
    exec_lock: Mutex<()>,
    shared: Shared,
    macros: Option<macros::Store>,
    recorder: Mutex<Option<Recorder>>,
}

struct CallMeta<'a> {
    transport: &'a str,
    client: String,
    modern: bool,
}

impl Server {
    pub fn new(o: ServerOptions) -> Self {
        Self {
            limiter: RateLimiter::new(&o.policy.rate_limit),
            shared: Shared::new(o.platform.clone(), o.control.clone()),
            macros: o.macro_dir.map(macros::Store::new),
            recorder: Mutex::new(None),
            platform: o.platform,
            policy: o.policy,
            confirmer: o.confirmer,
            control: o.control,
            audit: o.audit,
            status_extra: o.status_extra,
            exec_lock: Mutex::new(()),
        }
    }

    pub fn events(&self) -> &Arc<EventHub> {
        &self.shared.events
    }

    pub fn control(&self) -> &Arc<Control> {
        &self.control
    }

    pub fn audit(&self) -> Option<&Arc<AuditLog>> {
        self.audit.as_ref()
    }

    pub fn record(&self, e: AuditEntry) {
        if let Some(a) = &self.audit {
            a.record(e);
        }
    }

    pub fn handle_text(&self, session: &mut Session, transport: &str, text: &str) -> Reply {
        match serde_json::from_str::<Value>(text) {
            Ok(v) => self.handle(session, transport, v),
            Err(e) => Reply::error(Value::Null, PARSE_ERROR, format!("parse error: {e}"), None, 400),
        }
    }

    pub fn handle(&self, session: &mut Session, transport: &str, msg: Value) -> Reply {
        let Some(obj) = msg.as_object() else {
            let what = if msg.is_array() { "batch requests are not supported" } else { "message must be a JSON object" };
            return Reply::error(Value::Null, INVALID_REQUEST, what, None, 400);
        };
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            let id = obj.get("id").cloned().unwrap_or(Value::Null);
            return Reply::error(id, INVALID_REQUEST, "jsonrpc must be \"2.0\"", None, 400);
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            if obj.contains_key("result") || obj.contains_key("error") {
                return Reply::accepted();
            }
            let id = obj.get("id").cloned().unwrap_or(Value::Null);
            return Reply::error(id, INVALID_REQUEST, "missing method", None, 400);
        };
        let Some(id) = obj.get("id").cloned() else {
            if method == "notifications/initialized" {
                session.initialized = session.protocol_version.is_some() || session.initialized;
            }
            return Reply::accepted();
        };
        if !(id.is_string() || id.is_i64() || id.is_u64()) {
            return Reply::error(Value::Null, INVALID_REQUEST, "id must be a string or integer", None, 400);
        }
        let params = obj.get("params").cloned().unwrap_or(json!({}));
        if !params.is_object() {
            return Reply::error(id, INVALID_PARAMS, "params must be an object", None, 400);
        }

        let modern = modern_version(&msg).map(str::to_string);
        if let Some(v) = &modern {
            if method == "initialize" {
                return Reply::error(id, INVALID_REQUEST, "initialize is not used with per-request protocol metadata", None, 400);
            }
            if !MODERN_VERSIONS.contains(&v.as_str()) {
                return Reply::error(
                    id,
                    UNSUPPORTED_PROTOCOL_VERSION,
                    "Unsupported protocol version",
                    Some(json!({"supported": all_versions(), "requested": v})),
                    400,
                );
            }
        }

        let client = if modern.is_some() {
            params["_meta"][META_CLIENT_INFO]["name"].as_str().map(str::to_string)
        } else {
            session.client_name.clone()
        }
        .unwrap_or_else(|| "unknown client".into());
        let meta = CallMeta { transport, client, modern: modern.is_some() };

        let result = match method {
            "initialize" => return self.initialize(session, id, &params),
            "server/discover" => self.discover(),
            "ping" => json!({}),
            "tools/list" | "tools/call" if modern.is_none() && !session.initialized && session.protocol_version.is_none() => {
                return Reply::error(id, INVALID_REQUEST, "not initialized: send initialize first (or use per-request _meta)", None, 400);
            }
            "tools/list" => {
                let list: Vec<Value> = tools::tool_list()
                    .into_iter()
                    .filter(|t| t["name"].as_str().is_some_and(|n| self.policy.client_allows(&meta.client, n)))
                    .collect();
                json!({"tools": list})
            }
            "tools/call" => match self.call_tool(&meta, &params) {
                Ok(v) => v,
                Err((code, message)) => return Reply::error(id, code, message, None, 200),
            },
            _ => {
                let status = if meta.modern { 404 } else { 200 };
                return Reply::error(id, METHOD_NOT_FOUND, format!("method not found: {method}"), None, status);
            }
        };
        let mut result = result;
        if meta.modern {
            result["resultType"] = json!("complete");
        }
        Reply::ok(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn server_info() -> Value {
        json!({"name": "deskd", "title": "deskd desktop control", "version": crate::VERSION})
    }

    fn capabilities() -> Value {
        json!({"tools": {"listChanged": false}})
    }

    fn initialize(&self, session: &mut Session, id: Value, params: &Value) -> Reply {
        let requested = params.get("protocolVersion").and_then(Value::as_str);
        let Some(requested) = requested else {
            return Reply::error(id, INVALID_PARAMS, "initialize requires protocolVersion", None, 400);
        };
        let version = if LEGACY_VERSIONS.contains(&requested) { requested } else { LEGACY_VERSIONS[0] };
        session.protocol_version = Some(version.to_string());
        session.client_name = params["clientInfo"]["name"].as_str().map(str::to_string);
        session.initialized = true;
        Reply::ok(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": version,
                "capabilities": Self::capabilities(),
                "serverInfo": Self::server_info(),
                "instructions": INSTRUCTIONS
            }
        }))
    }

    fn discover(&self) -> Value {
        json!({
            "supportedVersions": all_versions(),
            "capabilities": Self::capabilities(),
            "_meta": {META_SERVER_INFO: Self::server_info()},
            "instructions": INSTRUCTIONS
        })
    }

    pub fn status_payload(&self) -> Value {
        let decisions: serde_json::Map<String, Value> = tools::TOOL_NAMES
            .iter()
            .map(|t| (t.to_string(), serde_json::to_value(self.policy.decision_for(t)).unwrap_or(Value::Null)))
            .collect();
        let mut v = json!({
            "version": crate::VERSION,
            "platform": self.platform.name(),
            "paused": self.control.is_paused(),
            "kill_switch": {
                "hotkey": self.policy.hotkey.kill_switch,
                "registered": self.control.hotkey_registered()
            },
            "tray": self.control.tray_active(),
            "tools": decisions,
            "launch_allow": self.policy.launch.allow,
            "shell_enabled": self.policy.shell.enabled
        });
        if let (Some(dst), Some(src)) = (v.as_object_mut(), self.status_extra.as_object()) {
            for (k, val) in src {
                dst.insert(k.clone(), val.clone());
            }
        }
        v
    }

    fn window_title(&self, id: u64) -> String {
        self.platform
            .list_windows()
            .ok()
            .and_then(|ws| ws.into_iter().find(|w| w.id == id))
            .map(|w| if w.title.is_empty() { format!("untitled, {}", w.process) } else { w.title })
            .unwrap_or_else(|| "no such window".into())
    }

    fn call_tool(&self, meta: &CallMeta, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or((INVALID_PARAMS, "tools/call requires a string name".to_string()))?;
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        self.call_inner(meta, name, &args, None)
    }

    fn call_inner(&self, meta: &CallMeta, name: &str, args: &Value, in_macro: Option<&str>) -> Result<Value, (i64, String)> {
        let args = args.clone();
        let started = Instant::now();

        let mut entry = AuditEntry::event("tool_call");
        entry.transport = Some(meta.transport.to_string());
        entry.client = Some(meta.client.clone());
        entry.tool = Some(name.to_string());
        entry.args = Some(args.clone());
        if let Some(m) = in_macro {
            entry.detail = Some(format!("macro {m}"));
        }

        let finish = |mut entry: AuditEntry, decision: &str, out: ToolOutput| -> Value {
            entry.decision = Some(decision.to_string());
            entry.outcome = Some(if out.is_error { "error" } else { "ok" }.to_string());
            entry.detail = Some(out.summary.clone());
            entry.duration_ms = Some(started.elapsed().as_millis() as u64);
            self.record(entry);
            let mut r = json!({"content": out.content, "isError": out.is_error});
            if let Some(s) = out.structured {
                r["structuredContent"] = s;
            }
            r
        };

        let call = match tools::parse(name, &args) {
            Ok(c) => c,
            Err(ParseError::UnknownTool(t)) => {
                entry.decision = Some("unknown_tool".into());
                entry.outcome = Some("error".into());
                self.record(entry);
                return Err((INVALID_PARAMS, format!("Unknown tool: {t}")));
            }
            Err(ParseError::InvalidArgs(m)) => return Ok(finish(entry, "invalid_args", ToolOutput::error(m))),
        };
        let mut call = call;

        if !self.policy.client_allows(&meta.client, name) {
            let msg = format!("denied by policy: tool {name} is not in the scope configured for client {:?}", meta.client);
            return Ok(finish(entry, "deny", ToolOutput::error(msg)));
        }
        if in_macro.is_some() && macros::is_meta_tool(name) {
            return Ok(finish(entry, "deny", ToolOutput::error(format!("{name} cannot run inside a macro"))));
        }
        match &mut call {
            ToolCall::ClickMark { mark, resolved, .. } => match self.shared.mark(*mark) {
                Some(m) => *resolved = Some(m),
                None => {
                    let msg = format!("no mark {mark}; call screenshot_marks first (each call replaces the previous marks)");
                    return Ok(finish(entry, "invalid_args", ToolOutput::error(msg)));
                }
            },
            ToolCall::MacroRun { name: mname, steps, .. } => {
                let loaded = match &self.macros {
                    Some(store) => store.load(mname),
                    None => Err("macros are not available in this mode".to_string()),
                };
                match loaded {
                    Ok(m) => *steps = Some(m.steps),
                    Err(e) => return Ok(finish(entry, "invalid_args", ToolOutput::error(e))),
                }
            }
            _ => {}
        }

        let exempt = matches!(call, ToolCall::Status);
        if self.control.is_paused() && !exempt {
            return Ok(finish(entry, "paused", ToolOutput::error(paused_message(&self.policy))));
        }
        if let Err(wait) = self.limiter.check(name) {
            let msg = format!("rate limited: try again in {} ms", wait.as_millis().max(1));
            return Ok(finish(entry, "rate_limited", ToolOutput::error(msg)));
        }
        let verdict = self.policy.evaluate(&call);
        if let Verdict::Deny(reason) = &verdict {
            return Ok(finish(entry, "deny", ToolOutput::error(format!("denied by policy: {reason}"))));
        }

        let guard = self.exec_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut decision = "allow";
        if verdict == Verdict::Ask && in_macro.is_some() {
            decision = "ask:approved_with_macro";
        } else if verdict == Verdict::Ask {
            let req = ConfirmRequest {
                tool: name.to_string(),
                summary: call.describe(&|id| self.window_title(id)),
                args_pretty: truncate_chars(&serde_json::to_string_pretty(&args).unwrap_or_default(), 1500),
                client: meta.client.clone(),
                transport: meta.transport.to_string(),
                timeout: Duration::from_secs(self.policy.confirm.timeout_secs),
            };
            let (d, refusal) = match self.confirmer.confirm(&req) {
                ConfirmOutcome::Approved => ("ask:approved", None),
                ConfirmOutcome::Declined => ("ask:declined", Some("the user declined this action".to_string())),
                ConfirmOutcome::TimedOut => ("ask:timeout", Some("no answer to the confirmation dialog before the timeout".to_string())),
                ConfirmOutcome::Unavailable(why) => ("ask:unavailable", Some(format!("confirmation needed but could not be shown: {why}"))),
            };
            decision = d;
            if let Some(r) = refusal {
                return Ok(finish(entry, decision, ToolOutput::error(format!("not approved: {r}"))));
            }
        }
        if self.control.is_paused() && !exempt {
            return Ok(finish(entry, "paused", ToolOutput::error(paused_message(&self.policy))));
        }

        let out = match &call {
            ToolCall::MacroRun { name: mname, continue_on_error, speed, steps } => {
                drop(guard);
                self.run_macro(meta, mname, steps.as_deref().unwrap_or_default(), *continue_on_error, *speed)
            }
            ToolCall::MacroRecordStart { .. } | ToolCall::MacroRecordStop { .. } | ToolCall::MacroList | ToolCall::MacroDelete { .. } => {
                self.macro_tool(&call)
            }
            _ => {
                let ctx = ExecContext {
                    platform: self.platform.as_ref(),
                    control: &self.control,
                    policy: &self.policy,
                    status: if matches!(call, ToolCall::Status) { self.status_payload() } else { Value::Null },
                    shared: &self.shared,
                };
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tools::execute(&call, &ctx))) {
                    Ok(out) => out,
                    Err(p) => {
                        let msg = p
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                            .unwrap_or_else(|| "unknown panic".into());
                        ToolOutput::error(format!("internal error in {name}: {msg}"))
                    }
                }
            }
        };
        if !out.is_error && in_macro.is_none() && !macros::is_meta_tool(name) {
            let mut rec = self.recorder.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = rec.as_mut() {
                r.push(name, &args);
            }
        }
        Ok(finish(entry, decision, out))
    }

    fn macro_tool(&self, call: &ToolCall) -> ToolOutput {
        let Some(store) = &self.macros else {
            return ToolOutput::error("macros are not available in this mode");
        };
        let mut rec = self.recorder.lock().unwrap_or_else(|e| e.into_inner());
        match call {
            ToolCall::MacroRecordStart { name } => {
                if let Some(r) = rec.as_ref() {
                    return ToolOutput::error(format!("already recording {:?}; stop it first", r.name));
                }
                *rec = Some(Recorder::new(name));
                ToolOutput::json(json!({"recording": name}), format!("recording {name}"))
            }
            ToolCall::MacroRecordStop { discard } => {
                let Some(r) = rec.take() else {
                    return ToolOutput::error("not recording");
                };
                if *discard {
                    return ToolOutput::json(json!({"discarded": r.name, "steps": r.steps.len()}), "discarded");
                }
                if r.steps.is_empty() {
                    return ToolOutput::error(format!("macro {:?} has no steps; nothing saved", r.name));
                }
                let m = Macro { name: r.name.clone(), created: crate::timeutil::now_rfc3339(), steps: r.steps };
                match store.save(&m) {
                    Ok(path) => ToolOutput::json(
                        json!({"saved": m.name, "path": path, "steps": m.steps}),
                        format!("saved {} with {} steps", m.name, m.steps.len()),
                    ),
                    Err(e) => ToolOutput::error(e),
                }
            }
            ToolCall::MacroList => {
                let list: Vec<Value> = store.list().into_iter().map(|(n, c)| json!({"name": n, "steps": c})).collect();
                let recording = rec.as_ref().map(|r| json!({"name": r.name, "steps": r.steps.len()}));
                let n = list.len();
                ToolOutput::json(json!({"macros": list, "recording": recording}), format!("{n} macros"))
            }
            ToolCall::MacroDelete { name } => match store.delete(name) {
                Ok(()) => ToolOutput::json(json!({"deleted": name}), format!("deleted {name}")),
                Err(e) => ToolOutput::error(e),
            },
            _ => ToolOutput::error("not a macro tool"),
        }
    }

    fn run_macro(&self, meta: &CallMeta, name: &str, steps: &[macros::MacroStep], continue_on_error: bool, speed: f64) -> ToolOutput {
        let mut results = Vec::new();
        let mut failed = 0;
        for (i, step) in steps.iter().enumerate() {
            if self.control.is_paused() {
                results.push(json!({"step": i + 1, "tool": step.tool, "error": "paused by the kill switch"}));
                failed += 1;
                break;
            }
            if step.delay_ms > 0 {
                std::thread::sleep(Duration::from_millis((step.delay_ms as f64 / speed) as u64));
            }
            let r = self.call_inner(meta, &step.tool, &step.arguments, Some(name));
            let (ok, text) = match &r {
                Ok(v) => (
                    v["isError"] != json!(true),
                    v["content"].as_array().and_then(|c| c.iter().find(|x| x["type"] == "text")).and_then(|x| x["text"].as_str()).unwrap_or("").to_string(),
                ),
                Err((_, m)) => (false, m.clone()),
            };
            let short: String = text.chars().take(300).collect();
            results.push(json!({"step": i + 1, "tool": step.tool, "ok": ok, "result": short}));
            if !ok {
                failed += 1;
                if !continue_on_error {
                    break;
                }
            }
        }
        let ran = results.len();
        let v = json!({"macro": name, "steps": steps.len(), "ran": ran, "failed": failed, "results": results});
        let summary = format!("macro {name}: ran {ran}/{}, {failed} failed", steps.len());
        let mut out = ToolOutput::json(v, summary);
        out.is_error = failed > 0;
        out
    }
}

fn paused_message(p: &Policy) -> String {
    let how = if p.hotkey.kill_switch.trim().is_empty() {
        "the tray menu".to_string()
    } else {
        format!("the tray menu or {}", p.hotkey.kill_switch)
    };
    format!("deskd is paused by the user (kill switch). Only the user can resume it, from {how}. Stop and ask the user.")
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}\n... (truncated)", s.chars().take(max).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::mock::MockPlatform;
    use crate::policy::Decision;

    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    struct Scripted(ConfirmOutcome, Mutex<Vec<ConfirmRequest>>);
    impl Confirmer for Scripted {
        fn confirm(&self, req: &ConfirmRequest) -> ConfirmOutcome {
            self.1.lock().unwrap().push(req.clone());
            self.0.clone()
        }
    }

    struct Fixture {
        server: Server,
        mock: Arc<MockPlatform>,
        confirmer: Arc<Scripted>,
    }

    fn fixture_with(policy: Policy, outcome: ConfirmOutcome) -> Fixture {
        let mock = Arc::new(MockPlatform::default());
        let confirmer = Arc::new(Scripted(outcome, Mutex::new(vec![])));
        let server = Server::new(ServerOptions {
            platform: mock.clone(),
            policy,
            confirmer: confirmer.clone(),
            control: Arc::new(Control::new()),
            audit: None,
            status_extra: json!({}),
            macro_dir: Some(crate::test_tmp().join(format!("deskd-unit-macros-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)))),
        });
        Fixture { server, mock, confirmer }
    }

    fn fixture() -> Fixture {
        fixture_with(Policy::default(), ConfirmOutcome::Approved)
    }

    fn req(id: i64, method: &str, params: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    }

    fn init(f: &Fixture) -> Session {
        let mut s = Session::default();
        let r = f.server.handle(
            &mut s,
            "test",
            req(1, "initialize", json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "unit", "version": "1"}})),
        );
        assert_eq!(r.status, 200);
        let n = f.server.handle(&mut s, "test", json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        assert_eq!(n, Reply { body: None, status: 202 });
        s
    }

    fn call(f: &Fixture, s: &mut Session, name: &str, args: Value) -> Value {
        let r = f.server.handle(s, "test", req(9, "tools/call", json!({"name": name, "arguments": args})));
        r.body.unwrap()
    }

    #[test]
    fn initialize_negotiates_version() {
        let f = fixture();
        let mut s = Session::default();
        let r = f.server.handle(&mut s, "t", req(1, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}})));
        let b = r.body.unwrap();
        assert_eq!(b["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(b["result"]["serverInfo"]["name"], "deskd");
        assert_eq!(b["result"]["capabilities"]["tools"]["listChanged"], false);
        assert!(b["result"].get("resultType").is_none());
        let mut s2 = Session::default();
        let b = f.server.handle(&mut s2, "t", req(1, "initialize", json!({"protocolVersion": "1999-01-01"}))).body.unwrap();
        assert_eq!(b["result"]["protocolVersion"], LEGACY_VERSIONS[0]);
    }

    #[test]
    fn tools_list_requires_initialize_for_legacy_clients() {
        let f = fixture();
        let mut s = Session::default();
        let b = f.server.handle(&mut s, "t", req(2, "tools/list", json!({}))).body.unwrap();
        assert_eq!(b["error"]["code"], INVALID_REQUEST);
        let mut s = init(&f);
        let b = f.server.handle(&mut s, "t", req(2, "tools/list", json!({}))).body.unwrap();
        let tools = b["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), tools::TOOL_NAMES.len());
        assert!(tools.iter().all(|t| t["inputSchema"].is_object()));
    }

    #[test]
    fn modern_requests_are_stateless() {
        let f = fixture();
        let mut s = Session::default();
        let meta = json!({META_PROTOCOL_VERSION: "2026-07-28", META_CLIENT_INFO: {"name": "modern", "version": "1"}, "io.modelcontextprotocol/clientCapabilities": {}});
        let b = f.server.handle(&mut s, "t", req(1, "server/discover", json!({"_meta": meta}))).body.unwrap();
        assert_eq!(b["result"]["resultType"], "complete");
        assert!(b["result"]["supportedVersions"].as_array().unwrap().contains(&json!("2026-07-28")));
        let b = f.server.handle(&mut s, "t", req(2, "tools/list", json!({"_meta": meta}))).body.unwrap();
        assert_eq!(b["result"]["resultType"], "complete");
        let b = f
            .server
            .handle(&mut s, "t", req(3, "tools/call", json!({"_meta": meta, "name": "list_windows", "arguments": {}})))
            .body
            .unwrap();
        assert_eq!(b["result"]["isError"], false);
        assert_eq!(b["result"]["structuredContent"]["windows"][0]["id"], 42);
    }

    #[test]
    fn modern_unsupported_version_and_unknown_method() {
        let f = fixture();
        let mut s = Session::default();
        let r = f.server.handle(&mut s, "t", req(1, "tools/list", json!({"_meta": {META_PROTOCOL_VERSION: "2099-01-01"}})));
        assert_eq!(r.status, 400);
        let b = r.body.unwrap();
        assert_eq!(b["error"]["code"], UNSUPPORTED_PROTOCOL_VERSION);
        assert_eq!(b["error"]["data"]["requested"], "2099-01-01");
        let r = f.server.handle(&mut s, "t", req(2, "resources/list", json!({"_meta": {META_PROTOCOL_VERSION: "2026-07-28"}})));
        assert_eq!(r.status, 404);
        assert_eq!(r.body.unwrap()["error"]["code"], METHOD_NOT_FOUND);
    }

    #[test]
    fn malformed_messages() {
        let f = fixture();
        let mut s = Session::default();
        let r = f.server.handle_text(&mut s, "t", "{not json");
        assert_eq!(r.body.unwrap()["error"]["code"], PARSE_ERROR);
        let r = f.server.handle_text(&mut s, "t", "[]");
        assert_eq!(r.body.unwrap()["error"]["code"], INVALID_REQUEST);
        let r = f.server.handle(&mut s, "t", json!({"jsonrpc": "1.0", "id": 1, "method": "ping"}));
        assert_eq!(r.body.unwrap()["error"]["code"], INVALID_REQUEST);
        let r = f.server.handle(&mut s, "t", json!({"jsonrpc": "2.0", "id": 1.5, "method": "ping"}));
        assert_eq!(r.body.unwrap()["error"]["code"], INVALID_REQUEST);
        let r = f.server.handle(&mut s, "t", req(4, "ping", json!({})));
        assert_eq!(r.body.unwrap()["result"], json!({}));
        let r = f.server.handle(&mut s, "t", req(5, "nope/nope", json!({})));
        assert_eq!(r.body.unwrap()["error"]["code"], METHOD_NOT_FOUND);
        let r = f.server.handle(&mut s, "t", json!({"jsonrpc": "2.0", "id": 3, "result": {}}));
        assert_eq!(r.status, 202);
    }

    #[test]
    fn tools_call_happy_path_and_errors() {
        let f = fixture();
        let mut s = init(&f);
        let b = call(&f, &mut s, "list_windows", json!({}));
        assert_eq!(b["result"]["isError"], false);
        assert_eq!(b["result"]["structuredContent"]["windows"][0]["title"], "Mock Window");

        let b = call(&f, &mut s, "screenshot", json!({"max_width": 20}));
        let content = b["result"]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["mimeType"], "image/png");
        assert!(content[1]["text"].as_str().unwrap().contains("\"scale\":0.5"));

        let b = call(&f, &mut s, "format_disk", json!({}));
        assert_eq!(b["error"]["code"], INVALID_PARAMS);
        let b = call(&f, &mut s, "mouse_move", json!({"x": "left"}));
        assert_eq!(b["result"]["isError"], true);
        let b = f.server.handle(&mut s, "t", req(3, "tools/call", json!({"arguments": {}}))).body.unwrap();
        assert_eq!(b["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn deny_ask_and_pause_gate_execution() {
        let f = fixture_with(Policy::default(), ConfirmOutcome::Declined);
        let mut s = init(&f);
        let b = call(&f, &mut s, "run_shell", json!({"command": "whoami"}));
        assert_eq!(b["result"]["isError"], true);
        assert!(b["result"]["content"][0]["text"].as_str().unwrap().contains("denied by policy"));
        let b = call(&f, &mut s, "type_text", json!({"text": "hi", "expect_window_id": 42}));
        assert_eq!(b["result"]["isError"], true);
        assert!(b["result"]["content"][0]["text"].as_str().unwrap().contains("declined"));
        let asked = f.confirmer.1.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].summary, "Type \"hi\" into window 42 (Mock Window).");
        assert_eq!(asked[0].client, "unit");
        drop(asked);
        assert!(!f.mock.calls().iter().any(|c| c.starts_with("type")));

        f.server.control().set_paused(true);
        let b = call(&f, &mut s, "list_windows", json!({}));
        assert_eq!(b["result"]["isError"], true);
        assert!(b["result"]["content"][0]["text"].as_str().unwrap().contains("paused"));
        f.server.control().set_paused(false);
        assert_eq!(call(&f, &mut s, "list_windows", json!({}))["result"]["isError"], false);
    }

    #[test]
    fn approved_ask_executes() {
        let mut p = Policy::default();
        p.tools.insert("clipboard_set".into(), Decision::Ask);
        p.tools.insert("clipboard_get".into(), Decision::Allow);
        let f = fixture_with(p, ConfirmOutcome::Approved);
        let mut s = init(&f);
        assert_eq!(call(&f, &mut s, "clipboard_set", json!({"text": "abc"}))["result"]["isError"], false);
        let b = call(&f, &mut s, "clipboard_get", json!({}));
        assert_eq!(b["result"]["structuredContent"]["text"], "abc");
        assert_eq!(f.confirmer.1.lock().unwrap().len(), 1);
    }

    #[test]
    fn rate_limit_applies_per_call() {
        let mut p = Policy::default();
        p.rate_limit.per_second = 0.01;
        p.rate_limit.burst = 2;
        let f = fixture_with(p, ConfirmOutcome::Approved);
        let mut s = init(&f);
        assert_eq!(call(&f, &mut s, "cursor_position", json!({}))["result"]["isError"], false);
        assert_eq!(call(&f, &mut s, "cursor_position", json!({}))["result"]["isError"], false);
        let b = call(&f, &mut s, "cursor_position", json!({}));
        assert_eq!(b["result"]["isError"], true);
        assert!(b["result"]["content"][0]["text"].as_str().unwrap().contains("rate limited"));
    }

    #[test]
    fn status_reports_policy_and_pause() {
        let f = fixture();
        let mut s = init(&f);
        let b = call(&f, &mut s, "status", json!({}));
        let st = &b["result"]["structuredContent"];
        assert_eq!(st["paused"], false);
        assert_eq!(st["tools"]["run_shell"], "deny");
        assert_eq!(st["kill_switch"]["hotkey"], "ctrl+alt+shift+k");
    }

    fn allow_all() -> Policy {
        let mut p = Policy::default();
        p.default = Decision::Allow;
        for d in p.tools.values_mut() {
            if *d == Decision::Ask {
                *d = Decision::Allow;
            }
        }
        p
    }

    #[test]
    fn set_of_marks_then_click_mark() {
        let f = fixture();
        let mut s = init(&f);
        let r = call(&f, &mut s, "click_mark", json!({"mark": 1}));
        assert_eq!(r["result"]["isError"], true);
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("screenshot_marks first"));

        let r = call(&f, &mut s, "screenshot_marks", json!({"window_id": 42}));
        assert_eq!(r["result"]["isError"], false, "{r}");
        let content = r["result"]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "image");
        assert!(content[2]["text"].as_str().unwrap().contains("#1 Button \"OK\""));

        let r = call(&f, &mut s, "click_mark", json!({"mark": 1}));
        assert_eq!(r["result"]["isError"], false, "{r}");
        let asked = f.confirmer.1.lock().unwrap();
        assert!(asked.last().unwrap().summary.contains("mark 1: Button \"OK\""), "{}", asked.last().unwrap().summary);
        assert!(f.mock.calls().iter().any(|c| c.starts_with("ui_act 42") && c.contains("path \"0\"")));
        drop(asked);
        let r = call(&f, &mut s, "click_mark", json!({"mark": 2}));
        assert_eq!(r["result"]["isError"], true);
    }

    #[test]
    fn macro_record_and_replay() {
        let f = fixture_with(allow_all(), ConfirmOutcome::Declined);
        let mut s = init(&f);
        assert_eq!(call(&f, &mut s, "macro_record_start", json!({"name": "demo"}))["result"]["isError"], false);
        call(&f, &mut s, "mouse_move", json!({"x": 5, "y": 6}));
        call(&f, &mut s, "status", json!({}));
        call(&f, &mut s, "mouse_move", json!({"x": "bad"}));
        call(&f, &mut s, "clipboard_set", json!({"text": "hi"}));
        let r = call(&f, &mut s, "macro_record_stop", json!({}));
        assert_eq!(r["result"]["structuredContent"]["steps"].as_array().unwrap().len(), 2, "{r}");
        let r = call(&f, &mut s, "macro_list", json!({}));
        assert_eq!(r["result"]["structuredContent"]["macros"][0]["name"], "demo");

        let before = f.mock.calls().len();
        let r = call(&f, &mut s, "macro_run", json!({"name": "demo", "speed": 10}));
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert_eq!(r["result"]["structuredContent"]["ran"], 2);
        let new: Vec<String> = f.mock.calls()[before..].to_vec();
        assert!(new.iter().any(|c| c.contains("mouse_move")), "{new:?}");
        assert!(new.iter().any(|c| c.contains("clipboard_set")), "{new:?}");

        let mut p = allow_all();
        p.tools.insert("clipboard_set".into(), Decision::Deny);
        let f2 = Fixture { server: Server::new(ServerOptions {
            platform: f.mock.clone(),
            policy: p,
            confirmer: f.confirmer.clone(),
            control: Arc::new(Control::new()),
            audit: None,
            status_extra: json!({}),
            macro_dir: f.server.macros.as_ref().map(|m| m.dir().to_path_buf()),
        }), mock: f.mock.clone(), confirmer: f.confirmer.clone() };
        let mut s2 = init(&f2);
        let r = call(&f2, &mut s2, "macro_run", json!({"name": "demo"}));
        assert_eq!(r["result"]["isError"], true);
        assert_eq!(r["result"]["structuredContent"]["failed"], 1);
        assert!(r["result"]["structuredContent"]["results"][1]["result"].as_str().unwrap().contains("denied by policy"));

        assert_eq!(call(&f, &mut s, "macro_delete", json!({"name": "demo"}))["result"]["isError"], false);
        assert_eq!(call(&f, &mut s, "macro_run", json!({"name": "demo"}))["result"]["isError"], true);
        let _ = std::fs::remove_dir_all(f.server.macros.as_ref().unwrap().dir());
    }

    #[test]
    fn macro_run_asks_once_with_the_step_list() {
        let f = fixture_with(Policy::default(), ConfirmOutcome::Declined);
        let mut s = init(&f);
        call(&f, &mut s, "macro_record_start", json!({"name": "m1"}));
        call(&f, &mut s, "mouse_move", json!({"x": 1, "y": 2}));
        call(&f, &mut s, "macro_record_stop", json!({}));
        let r = call(&f, &mut s, "macro_run", json!({"name": "m1"}));
        assert_eq!(r["result"]["isError"], true);
        let asked = f.confirmer.1.lock().unwrap();
        let summary = &asked.last().unwrap().summary;
        assert!(summary.contains("Run macro \"m1\" (1 steps)") && summary.contains("mouse_move"), "{summary}");
        let _ = std::fs::remove_dir_all(f.server.macros.as_ref().unwrap().dir());
    }

    #[test]
    fn client_scopes_filter_list_and_calls() {
        let mut p = Policy::default();
        p.clients.insert("unit".into(), crate::policy::ClientScope { tools: vec!["status".into(), "list_windows".into()] });
        let f = fixture_with(p, ConfirmOutcome::Approved);
        let mut s = init(&f);
        let r = f.server.handle(&mut s, "test", req(2, "tools/list", json!({})));
        let names: Vec<String> = r.body.unwrap()["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["status", "list_windows"]);
        assert_eq!(call(&f, &mut s, "list_windows", json!({}))["result"]["isError"], false);
        let r = call(&f, &mut s, "cursor_position", json!({}));
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("not in the scope"));
    }

    #[test]
    fn ocr_and_region_screenshot() {
        let f = fixture();
        let mut s = init(&f);
        let r = call(&f, &mut s, "ocr", json!({"find": "deskd"}));
        assert_eq!(r["result"]["structuredContent"]["matches"][0]["line"], "Hello deskd", "{r}");
        let r = call(&f, &mut s, "ocr", json!({"window_id": 42, "monitor": 0}));
        assert_eq!(r["result"]["isError"], true);
        let r = call(&f, &mut s, "screenshot", json!({"region": {"x": 1, "y": 2, "width": 3, "height": 4}}));
        assert_eq!(r["result"]["isError"], false);
        assert!(f.mock.calls().iter().any(|c| c.contains("Region(Rect { x: 1, y: 2, width: 3, height: 4 })")));
        let r = call(&f, &mut s, "screenshot", json!({"monitor": 0}));
        assert_eq!(r["result"]["isError"], false);
        let r = call(&f, &mut s, "screenshot", json!({"monitor": 5}));
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("no monitor 5"));
    }

    #[test]
    fn events_subscribe_and_poll_from_the_watcher() {
        let f = fixture();
        let mut s = init(&f);
        let r = call(&f, &mut s, "events_subscribe", json!({"kinds": ["window_opened", "nope"]}));
        assert_eq!(r["result"]["isError"], true);
        let r = call(&f, &mut s, "events_subscribe", json!({"kinds": ["window_opened", "focus_changed"]}));
        assert_eq!(r["result"]["structuredContent"]["subscribed"], json!(["focus_changed", "window_opened"]));
        let r = call(&f, &mut s, "events_poll", json!({"wait_ms": 300}));
        assert_eq!(r["result"]["structuredContent"]["events"], json!([]));
        f.server.events().emit("window_opened", 7, "New", "x.exe");
        let r = call(&f, &mut s, "events_poll", json!({}));
        assert_eq!(r["result"]["structuredContent"]["events"][0]["window_id"], 7);
        let r = call(&f, &mut s, "events_unsubscribe", json!({}));
        assert_eq!(r["result"]["structuredContent"]["subscribed"], json!([]));
    }
}
