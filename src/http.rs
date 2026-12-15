
use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use serde_json::Value;
use tiny_http::{Header, Method, Request, Response};

use crate::audit::AuditEntry;
use crate::config::{generate_token, token_eq};
use crate::mcp::{self, HEADER_MISMATCH, INVALID_REQUEST, PARSE_ERROR, Server, Session, error_body};

const MAX_BODY: u64 = 4 * 1024 * 1024;
const MAX_SESSIONS: usize = 64;
const MAX_IN_FLIGHT: usize = 16;

pub struct HttpState {
    server: Arc<Server>,
    token: String,
    port: u16,
    sessions: Mutex<HashMap<String, Session>>,
    in_flight: AtomicUsize,
}

impl HttpState {
    pub fn new(server: Arc<Server>, token: String, port: u16) -> Self {
        Self { server, token, port, sessions: Mutex::new(HashMap::new()), in_flight: AtomicUsize::new(0) }
    }
}

pub fn serve(state: Arc<HttpState>) -> Result<(), String> {
    let http = tiny_http::Server::http(("127.0.0.1", state.port))
        .map_err(|e| format!("cannot listen on 127.0.0.1:{}: {e}", state.port))?;
    eprintln!("deskd: MCP endpoint http://127.0.0.1:{}/mcp", state.port);
    for req in http.incoming_requests() {
        if state.in_flight.fetch_add(1, Ordering::SeqCst) >= MAX_IN_FLIGHT {
            state.in_flight.fetch_sub(1, Ordering::SeqCst);
            let _ = req.respond(text(503, "too many concurrent requests"));
            continue;
        }
        let st = state.clone();
        std::thread::spawn(move || {
            let resp = handle(&st, req);
            st.in_flight.fetch_sub(1, Ordering::SeqCst);
            resp
        });
    }
    Ok(())
}

fn header(req: &Request, name: &str) -> Option<String> {
    req.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name)).map(|h| h.value.as_str().to_string())
}

fn hdr(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("static header is valid")
}

fn text(status: u16, msg: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_data(msg.as_bytes().to_vec())
        .with_status_code(status)
        .with_header(hdr("Content-Type", "text/plain; charset=utf-8"))
}

fn json_resp(status: u16, body: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_data(serde_json::to_vec(body).unwrap_or_default())
        .with_status_code(status)
        .with_header(hdr("Content-Type", "application/json"))
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    let name = if let Some(rest) = h.strip_prefix('[') {
        rest.split(']').next().map(|s| format!("[{s}]")).unwrap_or_default()
    } else {
        h.split(':').next().unwrap_or("").to_string()
    };
    matches!(name.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

pub fn check_host_origin(host: Option<&str>, origin: Option<&str>) -> Result<(), &'static str> {
    match host {
        Some(h) if is_loopback_host(h) => {}
        _ => return Err("Host header must be 127.0.0.1, localhost or [::1]"),
    }
    if let Some(o) = origin {
        let o = o.trim().to_ascii_lowercase();
        let rest = o.strip_prefix("http://").or_else(|| o.strip_prefix("https://"));
        match rest {
            Some(r) if is_loopback_host(r.trim_end_matches('/')) => {}
            _ => return Err("Origin is not a loopback origin"),
        }
    }
    Ok(())
}

pub fn bearer_ok(auth: Option<&str>, token: &str) -> bool {
    match auth.and_then(|a| a.trim().strip_prefix("Bearer ").or_else(|| a.trim().strip_prefix("bearer "))) {
        Some(t) => token_eq(t.trim(), token),
        None => false,
    }
}

pub fn decode_header_value(v: &str) -> Option<String> {
    if let Some(inner) = v.strip_prefix("=?base64?").and_then(|r| r.strip_suffix("?=")) {
        let bytes = base64::engine::general_purpose::STANDARD.decode(inner).ok()?;
        String::from_utf8(bytes).ok()
    } else {
        Some(v.to_string())
    }
}

pub fn validate_modern_headers(
    msg: &Value,
    protocol_header: Option<&str>,
    method_header: Option<&str>,
    name_header: Option<&str>,
) -> Result<(), String> {
    let body_version = mcp::modern_version(msg).unwrap_or_default();
    match protocol_header {
        Some(h) if h.trim() == body_version => {}
        Some(h) => return Err(format!("Header mismatch: MCP-Protocol-Version {h:?} does not match body {body_version:?}")),
        None => return Err("Header mismatch: MCP-Protocol-Version header is missing".into()),
    }
    let method = msg.get("method").and_then(Value::as_str).unwrap_or_default();
    match method_header {
        Some(h) if h.trim() == method => {}
        Some(h) => return Err(format!("Header mismatch: Mcp-Method {h:?} does not match body {method:?}")),
        None => return Err("Header mismatch: Mcp-Method header is missing".into()),
    }
    if method == "tools/call" {
        let name = msg["params"]["name"].as_str().unwrap_or_default();
        match name_header.map(|h| decode_header_value(h.trim())) {
            Some(Some(h)) if h == name => {}
            Some(_) => return Err(format!("Header mismatch: Mcp-Name does not match body {name:?}")),
            None => return Err("Header mismatch: Mcp-Name header is missing".into()),
        }
    }
    Ok(())
}

fn handle(st: &HttpState, mut req: Request) {
    let host = header(&req, "Host");
    let origin = header(&req, "Origin");
    if let Err(why) = check_host_origin(host.as_deref(), origin.as_deref()) {
        let _ = req.respond(json_resp(403, &error_body(Value::Null, INVALID_REQUEST, why, None)));
        return;
    }
    let path = req.url().split('?').next().unwrap_or("").to_string();
    if path != "/mcp" {
        let _ = req.respond(text(404, "not found; the MCP endpoint is /mcp"));
        return;
    }
    if !bearer_ok(header(&req, "Authorization").as_deref(), &st.token) {
        let mut e = AuditEntry::event("http_auth_failed");
        e.transport = Some("http".into());
        e.detail = Some(format!(
            "{} {} from {}",
            req.method(),
            path,
            req.remote_addr().map(|a| a.to_string()).unwrap_or_default()
        ));
        st.server.record(e);
        let resp = text(401, "missing or invalid bearer token").with_header(hdr("WWW-Authenticate", "Bearer realm=\"deskd\""));
        let _ = req.respond(resp);
        return;
    }

    match req.method() {
        Method::Post => {}
        Method::Delete => {
            let resp = match header(&req, "Mcp-Session-Id") {
                Some(id) => {
                    let removed = st.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(&id).is_some();
                    if removed { text(200, "session closed") } else { text(404, "unknown session") }
                }
                None => text(405, "DELETE needs an Mcp-Session-Id").with_header(hdr("Allow", "POST")),
            };
            let _ = req.respond(resp);
            return;
        }
        _ => {
            let _ = req.respond(text(405, "use POST").with_header(hdr("Allow", "POST, DELETE")));
            return;
        }
    }

    let ctype = header(&req, "Content-Type").unwrap_or_default().to_ascii_lowercase();
    if !ctype.starts_with("application/json") {
        let _ = req.respond(text(415, "Content-Type must be application/json"));
        return;
    }
    let mut body = Vec::new();
    if req.as_reader().take(MAX_BODY + 1).read_to_end(&mut body).is_err() {
        let _ = req.respond(text(400, "could not read body"));
        return;
    }
    if body.len() as u64 > MAX_BODY {
        let _ = req.respond(text(413, "body too large"));
        return;
    }
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            let _ = req.respond(json_resp(400, &error_body(Value::Null, PARSE_ERROR, format!("parse error: {e}"), None)));
            return;
        }
    };
    let id = msg.get("id").cloned().unwrap_or(Value::Null);

    if mcp::modern_version(&msg).is_some() {
        if let Err(m) = validate_modern_headers(
            &msg,
            header(&req, "MCP-Protocol-Version").as_deref(),
            header(&req, "Mcp-Method").as_deref(),
            header(&req, "Mcp-Name").as_deref(),
        ) {
            let _ = req.respond(json_resp(400, &error_body(id, HEADER_MISMATCH, m, None)));
            return;
        }
        let mut session = Session::default();
        let reply = st.server.handle(&mut session, "http", msg);
        respond(req, reply, None);
        return;
    }

    if let Some(v) = header(&req, "MCP-Protocol-Version") {
        if !mcp::LEGACY_VERSIONS.contains(&v.trim()) {
            let _ = req.respond(json_resp(400, &error_body(id, INVALID_REQUEST, format!("unsupported MCP-Protocol-Version {v:?}"), None)));
            return;
        }
    }
    let is_initialize = msg.get("method").and_then(Value::as_str) == Some("initialize");
    if is_initialize {
        if st.sessions.lock().unwrap_or_else(|e| e.into_inner()).len() >= MAX_SESSIONS {
            let _ = req.respond(text(503, "too many sessions; DELETE unused ones or restart deskd"));
            return;
        }
        let mut session = Session::default();
        let reply = st.server.handle(&mut session, "http", msg);
        let ok = reply.body.as_ref().map(|b| b.get("result").is_some()).unwrap_or(false);
        let sid = if ok {
            let sid = generate_token().unwrap_or_default()[..32].to_string();
            st.sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(sid.clone(), session);
            Some(sid)
        } else {
            None
        };
        respond(req, reply, sid);
        return;
    }
    let Some(sid) = header(&req, "Mcp-Session-Id") else {
        let _ = req.respond(json_resp(400, &error_body(id, INVALID_REQUEST, "missing Mcp-Session-Id (send initialize first)", None)));
        return;
    };
    let session = st.sessions.lock().unwrap_or_else(|e| e.into_inner()).get(&sid).cloned();
    let Some(mut session) = session else {
        let _ = req.respond(json_resp(404, &error_body(id, INVALID_REQUEST, "unknown or expired session", None)));
        return;
    };
    let reply = st.server.handle(&mut session, "http", msg);
    if let Some(s) = st.sessions.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&sid) {
        *s = session;
    }
    respond(req, reply, None);
}

fn respond(req: Request, reply: mcp::Reply, session_id: Option<String>) {
    let mut resp = match &reply.body {
        Some(b) => json_resp(reply.status, b),
        None => Response::from_data(Vec::new()).with_status_code(202),
    };
    if let Some(sid) = session_id {
        resp = resp.with_header(hdr("Mcp-Session-Id", &sid));
    }
    let _ = req.respond(resp);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn host_and_origin_rules() {
        assert!(check_host_origin(Some("127.0.0.1:8765"), None).is_ok());
        assert!(check_host_origin(Some("localhost:8765"), Some("http://localhost:3000")).is_ok());
        assert!(check_host_origin(Some("[::1]:8765"), Some("https://127.0.0.1")).is_ok());
        assert!(check_host_origin(None, None).is_err());
        assert!(check_host_origin(Some("evil.example:8765"), None).is_err());
        assert!(check_host_origin(Some("127.0.0.1:8765"), Some("http://evil.example")).is_err());
        assert!(check_host_origin(Some("127.0.0.1:8765"), Some("http://localhost.evil.example")).is_err());
        assert!(check_host_origin(Some("127.0.0.1:8765"), Some("null")).is_err());
    }

    #[test]
    fn bearer_parsing() {
        let t = "a".repeat(64);
        assert!(bearer_ok(Some(&format!("Bearer {t}")), &t));
        assert!(!bearer_ok(Some(&format!("Basic {t}")), &t));
        assert!(!bearer_ok(Some("Bearer wrong"), &t));
        assert!(!bearer_ok(None, &t));
    }

    #[test]
    fn modern_header_validation() {
        let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "screenshot", "_meta": {mcp::META_PROTOCOL_VERSION: "2026-07-28"}}});
        assert!(validate_modern_headers(&msg, Some("2026-07-28"), Some("tools/call"), Some("screenshot")).is_ok());
        assert!(validate_modern_headers(&msg, Some("2026-07-28"), Some("tools/call"), Some("=?base64?c2NyZWVuc2hvdA==?=")).is_ok());
        assert!(validate_modern_headers(&msg, None, Some("tools/call"), Some("screenshot")).is_err());
        assert!(validate_modern_headers(&msg, Some("2025-11-25"), Some("tools/call"), Some("screenshot")).is_err());
        assert!(validate_modern_headers(&msg, Some("2026-07-28"), Some("tools/list"), Some("screenshot")).is_err());
        assert!(validate_modern_headers(&msg, Some("2026-07-28"), Some("tools/call"), Some("type_text")).is_err());
        assert!(validate_modern_headers(&msg, Some("2026-07-28"), Some("tools/call"), None).is_err());
    }
}
