
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value, json};

use crate::audit::AuditLog;
use crate::confirm::DenyAll;
use crate::control::Control;
use crate::mcp::{Server, ServerOptions, Session};
use crate::platform;
use crate::policy::Policy;

const POLICY: &str = r#"
default = "deny"
[tools]
status = "allow"
cursor_position = "allow"
mouse_move = "allow"
list_windows = "allow"
list_monitors = "allow"
screenshot = "allow"
ui_element_at = "allow"
ocr = "allow"
[rate_limit]
per_second = 100000.0
burst = 100000
"#;

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i]
}

pub fn run(args: &[String]) -> Result<(), String> {
    let mut iterations = 30usize;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--iterations" => {
                iterations = it.next().and_then(|v| v.parse().ok()).filter(|n| *n > 0 && *n <= 10_000).ok_or("bad --iterations")?;
            }
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let audit_path = std::env::temp_dir().join(format!("deskd-bench-{}.jsonl", std::process::id()));
    let audit = Arc::new(AuditLog::open(&audit_path).map_err(|e| e.to_string())?);
    let server = Server::new(ServerOptions {
        platform: platform::native(),
        policy: Policy::from_toml(POLICY)?,
        confirmer: Arc::new(DenyAll),
        control: Arc::new(Control::new()),
        audit: Some(audit),
        status_extra: json!({}),
        macro_dir: None,
    });
    let mut session = Session::default();
    let init = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"bench","version":"1"}}});
    server.handle(&mut session, "bench", init);

    let call = |session: &mut Session, name: &str, args: Value| -> Result<Value, String> {
        let msg = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name": name, "arguments": args}}).to_string();
        let reply = server.handle_text(session, "bench", &msg);
        let body = reply.body.ok_or("no reply")?;
        let _ = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
        if body["result"]["isError"] == json!(true) || body.get("error").is_some() {
            return Err(format!("{name} failed: {body}"));
        }
        Ok(body["result"].clone())
    };

    let cur = call(&mut session, "cursor_position", json!({}))?;
    let (cx, cy) = (cur["structuredContent"]["x"].clone(), cur["structuredContent"]["y"].clone());
    let mons = call(&mut session, "list_monitors", json!({}))?;
    let primary = mons["structuredContent"]["monitors"]
        .as_array()
        .and_then(|m| m.iter().find(|m| m["primary"] == json!(true)).cloned())
        .ok_or("no primary monitor")?;
    let (px, py) = (primary["bounds"]["x"].as_i64().unwrap_or(0), primary["bounds"]["y"].as_i64().unwrap_or(0));
    let pw = primary["bounds"]["width"].as_i64().unwrap_or(800);

    let cases: Vec<(&str, &str, Value)> = vec![
        ("status", "status", json!({})),
        ("cursor_position", "cursor_position", json!({})),
        ("mouse_move (same spot)", "mouse_move", json!({"x": cx, "y": cy})),
        ("list_windows", "list_windows", json!({})),
        ("list_monitors", "list_monitors", json!({})),
        ("ui_element_at (cursor)", "ui_element_at", json!({"x": cx, "y": cy})),
        ("screenshot (desktop, 1568 px)", "screenshot", json!({})),
        ("screenshot (primary, full res)", "screenshot", json!({"monitor": primary["index"], "full_resolution": true})),
        ("ocr (600x200 region)", "ocr", json!({"region": {"x": px, "y": py, "width": 600.min(pw), "height": 200}})),
    ];

    println!("deskd {} bench, {iterations} iterations per call", crate::VERSION);
    println!("{:<32} {:>9} {:>9} {:>9} {:>9}", "call", "p50 ms", "p95 ms", "max ms", "min ms");
    for (label, tool, args) in cases {
        if let Err(e) = call(&mut session, tool, args.clone()) {
            println!("{label:<32} skipped: {e}");
            continue;
        }
        let mut t = Vec::with_capacity(iterations);
        for _ in 0..iterations {
            let start = Instant::now();
            call(&mut session, tool, args.clone())?;
            t.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        t.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "{label:<32} {:>9.2} {:>9.2} {:>9.2} {:>9.2}",
            percentile(&t, 0.5),
            percentile(&t, 0.95),
            t[t.len() - 1],
            t[0]
        );
    }
    let _ = std::fs::remove_file(&audit_path);
    Ok(())
}
