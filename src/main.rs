use std::process::ExitCode;
use std::sync::Arc;

use deskd::audit::{AuditEntry, AuditLog};
use deskd::config::{self, Paths};
use deskd::confirm::{Confirmer, DenyAll};
use deskd::control::Control;
use deskd::http::{self, HttpState};
use deskd::mcp::{Server, ServerOptions};
use deskd::{platform, stdio};
use serde_json::json;

const USAGE: &str = "deskd - local desktop control for MCP clients

USAGE:
  deskd stdio [OPTIONS]        serve MCP over stdin/stdout (for Claude Desktop / Claude Code)
  deskd http  [OPTIONS]        serve MCP over http://127.0.0.1:<port>/mcp (bearer token required)
  deskd init                   create the config directory, policy.toml and token
  deskd token                  print the HTTP bearer token (for pasting into a client config)
  deskd paths                  print config file locations
  deskd check-policy           validate policy.toml and print the effective decisions
  deskd sign-policy            sign policy.toml; afterwards deskd refuses to start if it changes
  deskd bench [--iterations N] measure the latency of harmless tool calls on this machine
  deskd version

OPTIONS:
  --port <N>        HTTP port (default from policy.toml, 8765)
  --no-tray         do not show the notification-area icon
  --no-hotkey       do not register the kill-switch hotkey
  --no-dialogs      never show confirmation dialogs; every \"ask\" is refused

ENVIRONMENT:
  DESKD_CONFIG_DIR  use this directory instead of %APPDATA%\\deskd
";

struct Flags {
    port: Option<u16>,
    tray: bool,
    hotkey: bool,
    dialogs: bool,
}

fn parse_flags(args: &[String]) -> Result<Flags, String> {
    let mut f = Flags { port: None, tray: true, hotkey: true, dialogs: true };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => {
                let v = it.next().ok_or("--port needs a value")?;
                f.port = Some(v.parse().map_err(|_| format!("bad port {v:?}"))?);
            }
            "--no-tray" => f.tray = false,
            "--no-hotkey" => f.hotkey = false,
            "--no-dialogs" => f.dialogs = false,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    Ok(f)
}

fn setup() -> Result<Paths, String> {
    let paths = Paths::resolve()?;
    config::ensure_layout(&paths)?;
    config::load_or_create_token(&paths)?;
    Ok(paths)
}

fn main() -> ExitCode {
    #[cfg(windows)]
    platform::win::enable_dpi_awareness();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("help");
    let result = match cmd {
        "stdio" | "http" => parse_flags(&args[1..]).and_then(|f| run(cmd, f)),
        "init" => setup().map(|p| {
            println!("config dir: {}", p.dir.display());
            println!("policy:     {}", p.policy.display());
            println!("token:      {}", p.token.display());
            println!("audit log:  {}", p.audit.display());
        }),
        "paths" => Paths::resolve().map(|p| {
            println!("{}", p.dir.display());
            println!("{}", p.policy.display());
            println!("{}", p.token.display());
            println!("{}", p.audit.display());
        }),
        "token" => setup().and_then(|p| config::load_or_create_token(&p)).map(|t| println!("{t}")),
        "check-policy" => setup().and_then(|p| {
            let sig = deskd::signing::verify(&p);
            let pol = config::load_policy(&p)?;
            for t in deskd::tools::TOOL_NAMES {
                println!("{t:20} {:?}", pol.decision_for(t));
            }
            println!("launch allow: {:?}", pol.launch.allow);
            println!("shell enabled: {}", pol.shell.enabled);
            for (c, s) in &pol.clients {
                println!("client {c:?}: {:?}", s.tools);
            }
            match sig {
                Ok(s) => println!("signature: {}", s.as_str()),
                Err(e) => println!("signature: INVALID ({e})"),
            }
            Ok(())
        }),
        "sign-policy" => setup().and_then(|p| {
            deskd::signing::sign(&p)?;
            println!("signed {} -> {}", p.policy.display(), p.policy_sig.display());
            println!("key: {} (keep it; deskd now refuses to start if the policy changes without re-signing)", p.policy_key.display());
            Ok(())
        }),
        "bench" => deskd::bench::run(&args[1..]),
        "version" | "--version" | "-V" => {
            println!("deskd {}", deskd::VERSION);
            Ok(())
        }
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command {other:?}\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("deskd: {e}");
            ExitCode::from(2)
        }
    }
}

fn run(mode: &str, flags: Flags) -> Result<(), String> {
    let paths = setup()?;
    let signature = deskd::signing::verify(&paths)?;
    let policy = config::load_policy(&paths)?;
    let token = config::load_or_create_token(&paths)?;
    let audit = Arc::new(AuditLog::open(&paths.audit).map_err(|e| format!("cannot open audit log: {e}"))?);
    let control = Arc::new(Control::new());

    #[cfg(windows)]
    {
        let hotkey = if flags.hotkey && !policy.hotkey.kill_switch.trim().is_empty() {
            let keys = deskd::keys::parse_combo(&policy.hotkey.kill_switch)?;
            let (mods, vk) = platform::win::hotkey_parts(&keys)?;
            Some((mods, vk, policy.hotkey.kill_switch.clone()))
        } else {
            None
        };
        if flags.tray || hotkey.is_some() {
            let st = platform::win::tray::start(platform::win::tray::UiOptions {
                control: control.clone(),
                audit: Some(audit.clone()),
                audit_path: paths.audit.clone(),
                config_dir: paths.dir.clone(),
                tray: flags.tray,
                hotkey,
                mode: mode.to_string(),
            });
            if let Some(e) = &st.hotkey_error {
                eprintln!("deskd: warning: kill-switch hotkey not registered: {e}");
            }
            eprintln!(
                "deskd: tray icon {}, kill switch {}",
                if st.tray_added { "shown" } else { "off" },
                if st.hotkey_registered { policy.hotkey.kill_switch.as_str() } else { "not registered" }
            );
        }
    }

    #[cfg(windows)]
    let confirmer: Arc<dyn Confirmer> =
        if flags.dialogs { Arc::new(platform::win::dialog::DialogConfirmer) } else { Arc::new(DenyAll) };
    #[cfg(not(windows))]
    let confirmer: Arc<dyn Confirmer> = {
        let _ = flags.dialogs;
        Arc::new(DenyAll)
    };

    let port = flags.port.unwrap_or(policy.http.port);
    let status_extra = json!({
        "mode": mode,
        "files": {
            "config_dir": paths.dir,
            "policy": paths.policy,
            "audit_log": paths.audit
        },
        "confirm_dialogs": flags.dialogs,
        "policy_signature": signature.as_str()
    });
    let server = Arc::new(Server::new(ServerOptions {
        platform: platform::native(),
        policy,
        confirmer,
        control,
        audit: Some(audit.clone()),
        status_extra,
        macro_dir: Some(paths.macros.clone()),
    }));
    let mut start = AuditEntry::event("start");
    start.transport = Some(mode.to_string());
    start.detail = Some(format!("deskd {} pid {}", deskd::VERSION, std::process::id()));
    audit.record(start);

    let result = match mode {
        "stdio" => stdio::serve(&server).map_err(|e| format!("stdio: {e}")),
        _ => http::serve(Arc::new(HttpState::new(server.clone(), token, port))),
    };
    audit.record(AuditEntry::event("stop"));
    #[cfg(windows)]
    platform::win::tray::shutdown();
    result
}
