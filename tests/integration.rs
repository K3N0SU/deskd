
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const TEST_POLICY: &str = r#"
default = "deny"
[tools]
status = "allow"
list_windows = "allow"
list_monitors = "allow"
cursor_position = "allow"
mouse_move = "allow"
clipboard_get = "allow"
clipboard_set = "allow"
screenshot = "allow"
type_text = "ask"
run_shell = "deny"
"#;

fn config_dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("deskd-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("policy.toml"), TEST_POLICY).unwrap();
    d
}

fn spawn(dir: &PathBuf, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_deskd"))
        .args(args)
        .args(["--no-tray", "--no-hotkey", "--no-dialogs"])
        .env("DESKD_CONFIG_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start deskd")
}

struct Stdio_ {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl Stdio_ {
    fn start(dir: &PathBuf) -> Self {
        let mut child = spawn(dir, &["stdio"]);
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, stdout, next_id: 1 }
    }

    fn send(&mut self, v: &Value) {
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad response {line:?}: {e}"));
        assert_eq!(v["id"], id, "response id mismatch: {v}");
        v
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name": name, "arguments": args}))
    }
}

impl Drop for Stdio_ {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn text_of(result: &Value) -> String {
    result["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

#[test]
fn stdio_initialize_list_and_safe_calls() {
    let dir = config_dir("stdio");
    let mut c = Stdio_::start(&dir);

    let init = c.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "integration-test", "version": "1"}}),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(init["result"]["serverInfo"]["name"], "deskd");
    c.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let list = c.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for want in ["screenshot", "list_windows", "type_text", "ui_tree", "ui_click", "run_shell"] {
        assert!(names.contains(&want), "missing {want}");
    }
    eprintln!("tools/list returned {} tools", tools.len());

    let r = c.call("list_windows", json!({}));
    assert_eq!(r["result"]["isError"], false, "{r}");
    let windows = r["result"]["structuredContent"]["windows"].as_array().unwrap();
    eprintln!("list_windows returned {} windows", windows.len());
    for w in windows {
        assert!(w["id"].as_u64().unwrap() > 0);
        assert!(w["bounds"]["width"].is_i64());
    }

    let r = c.call("list_monitors", json!({}));
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert!(!r["result"]["structuredContent"]["monitors"].as_array().unwrap().is_empty());

    let r = c.call("cursor_position", json!({}));
    let (x, y) = (r["result"]["structuredContent"]["x"].as_i64().unwrap(), r["result"]["structuredContent"]["y"].as_i64().unwrap());
    let r = c.call("mouse_move", json!({"x": x, "y": y}));
    assert_eq!(r["result"]["isError"], false, "{r}");
    let r = c.call("cursor_position", json!({}));
    assert_eq!(r["result"]["structuredContent"]["x"], x);
    assert_eq!(r["result"]["structuredContent"]["y"], y);

    let r = c.call("clipboard_get", json!({}));
    assert_eq!(r["result"]["isError"], false, "{r}");
    let before = r["result"]["structuredContent"].clone();
    if before["text_only"] == true && before["text"].is_string() {
        let old = before["text"].as_str().unwrap().to_string();
        let marker = format!("deskd round trip {}", std::process::id());
        assert_eq!(c.call("clipboard_set", json!({"text": marker}))["result"]["isError"], false);
        let got = c.call("clipboard_get", json!({}));
        assert_eq!(got["result"]["structuredContent"]["text"], marker);
        assert_eq!(c.call("clipboard_set", json!({"text": old}))["result"]["isError"], false);
        let restored = c.call("clipboard_get", json!({}));
        assert_eq!(restored["result"]["structuredContent"]["text"], old);
        eprintln!("clipboard round trip ok, previous text restored");
    } else {
        eprintln!("clipboard holds non-text data; round trip skipped to avoid losing it");
    }

    let r = c.call("no_such_tool", json!({}));
    assert_eq!(r["error"]["code"], -32602);
    let r = c.call("run_shell", json!({"command": "whoami"}));
    assert_eq!(r["result"]["isError"], true);
    assert!(text_of(&r["result"]).contains("denied by policy"));
    let r = c.call("launch_app", json!({"app": "notepad"}));
    assert!(text_of(&r["result"]).contains("denied by policy"), "default=deny must cover unlisted tools");
    let r = c.call("type_text", json!({"text": "should never be typed"}));
    assert_eq!(r["result"]["isError"], true);
    assert!(text_of(&r["result"]).contains("could not be shown"), "{r}");
    let r = c.call("mouse_move", json!({"x": "a"}));
    assert_eq!(r["result"]["isError"], true);
    let r = c.request("bogus/method", json!({}));
    assert_eq!(r["error"]["code"], -32601);

    drop(c);
    let log = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
    let entries: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let calls: Vec<&Value> = entries.iter().filter(|e| e["event"] == "tool_call").collect();
    assert!(calls.len() >= 10, "only {} tool_call entries", calls.len());
    assert!(calls.iter().any(|e| e["tool"] == "run_shell" && e["decision"] == "deny"));
    assert!(calls.iter().any(|e| e["tool"] == "type_text" && e["decision"] == "ask:unavailable"));
    let token = std::fs::read_to_string(dir.join("token")).unwrap();
    assert!(!log.contains(token.trim()), "token leaked into the audit log");
}

#[test]
fn stdio_modern_protocol_without_initialize() {
    let dir = config_dir("modern");
    let mut c = Stdio_::start(&dir);
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "modern-test", "version": "1"},
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let d = c.request("server/discover", json!({"_meta": meta}));
    assert_eq!(d["result"]["resultType"], "complete");
    let r = c.request("tools/call", json!({"_meta": meta, "name": "status", "arguments": {}}));
    assert_eq!(r["result"]["resultType"], "complete");
    assert_eq!(r["result"]["structuredContent"]["paused"], false);
    assert_eq!(r["result"]["structuredContent"]["platform"], "windows");
    let r = c.request("tools/list", json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2030-01-01"}}));
    assert_eq!(r["error"]["code"], -32022);
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct HttpResp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("bad body {:?}: {e}", self.body))
    }
}

fn http(port: u16, method: &str, headers: &[(&str, &str)], body: &str) -> HttpResp {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut req = format!("{method} /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let raw = String::from_utf8_lossy(&raw).to_string();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let mut lines = head.lines();
    let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
        .collect();
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") { dechunk(body) } else { body.to_string() };
    HttpResp { status, headers, body }
}

fn dechunk(mut s: &str) -> String {
    let mut out = String::new();
    while let Some((size, rest)) = s.split_once("\r\n") {
        let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if n == 0 {
            break;
        }
        out.push_str(&rest[..n]);
        s = &rest[n + 2..];
    }
    out
}

fn wait_for_port(port: u16) {
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(start.elapsed() < Duration::from_secs(10), "deskd http did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn http_auth_origin_session_and_modern_headers() {
    let dir = config_dir("http");
    let port = free_port();
    let mut child = spawn(&dir, &["http", "--port", &port.to_string()]);
    wait_for_port(port);
    let token = std::fs::read_to_string(dir.join("token")).unwrap().trim().to_string();
    let bearer = format!("Bearer {token}");
    let json_hdrs = [("Content-Type", "application/json"), ("Accept", "application/json, text/event-stream")];
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"http-test","version":"1"}}}"#;

    assert_eq!(http(port, "POST", &json_hdrs, init).status, 401);
    let mut h = json_hdrs.to_vec();
    h.push(("Authorization", "Bearer 0000"));
    assert_eq!(http(port, "POST", &h, init).status, 401);
    let mut h = json_hdrs.to_vec();
    h.push(("Authorization", &bearer));
    h.push(("Origin", "http://evil.example"));
    assert_eq!(http(port, "POST", &h, init).status, 403);

    let mut h = json_hdrs.to_vec();
    h.push(("Authorization", &bearer));
    let r = http(port, "POST", &h, init);
    assert_eq!(r.status, 200, "{}", r.body);
    let sid = r.header("Mcp-Session-Id").expect("session id").to_string();
    assert_eq!(r.json()["result"]["protocolVersion"], "2025-11-25");
    let mut hs = h.clone();
    hs.push(("Mcp-Session-Id", &sid));
    hs.push(("MCP-Protocol-Version", "2025-11-25"));
    let r = http(port, "POST", &hs, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert_eq!(r.status, 202);
    let r = http(port, "POST", &hs, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    assert_eq!(r.status, 200);
    assert!(r.json()["result"]["tools"].as_array().unwrap().len() > 20);
    let r = http(port, "POST", &hs, r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_windows","arguments":{}}}"#);
    assert_eq!(r.json()["result"]["isError"], false);
    assert_eq!(http(port, "POST", &h, r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#).status, 400);
    let mut bad = h.clone();
    bad.push(("Mcp-Session-Id", "nope"));
    assert_eq!(http(port, "POST", &bad, r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#).status, 404);
    assert_eq!(http(port, "GET", &h, "").status, 405);
    let mut del = h.clone();
    del.push(("Mcp-Session-Id", &sid));
    assert_eq!(http(port, "DELETE", &del, "").status, 200);

    let modern = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"status","arguments":{},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"m","version":"1"},"io.modelcontextprotocol/clientCapabilities":{}}}}"#;
    let mut hm = h.clone();
    hm.push(("MCP-Protocol-Version", "2026-07-28"));
    hm.push(("Mcp-Method", "tools/call"));
    let mut ok = hm.clone();
    ok.push(("Mcp-Name", "status"));
    let r = http(port, "POST", &ok, modern);
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["result"]["resultType"], "complete");
    let mut mismatch = hm.clone();
    mismatch.push(("Mcp-Name", "screenshot"));
    let r = http(port, "POST", &mismatch, modern);
    assert_eq!(r.status, 400);
    assert_eq!(r.json()["error"]["code"], -32020);

    let _ = child.kill();
    let _ = child.wait();
    let log = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
    assert!(log.contains("http_auth_failed"));
    assert!(!log.contains(&token), "token leaked into the audit log");
}

#[test]
fn signed_policy_refuses_to_start_after_an_edit() {
    let dir = config_dir("signed");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_deskd"))
            .args(args)
            .env("DESKD_CONFIG_DIR", &dir)
            .stdin(Stdio::null())
            .output()
            .expect("run deskd")
    };
    let out = run(&["sign-policy"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = run(&["check-policy"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("signature: verified"));
    let out = run(&["stdio", "--no-tray", "--no-hotkey", "--no-dialogs"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let policy = dir.join("policy.toml");
    let text = std::fs::read_to_string(&policy).unwrap();
    std::fs::write(&policy, text.replace("run_shell = \"deny\"", "run_shell = \"allow\"")).unwrap();
    let out = run(&["stdio", "--no-tray", "--no-hotkey", "--no-dialogs"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("does not match its signature"), "{err}");

    assert!(run(&["sign-policy"]).status.success());
    assert!(run(&["stdio", "--no-tray", "--no-hotkey", "--no-dialogs"]).status.success());
}
