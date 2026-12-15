use std::io::{self, BufRead, Write};

use crate::mcp::{Server, Session};

pub fn serve(server: &Server) -> io::Result<()> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut session = Session::default();
    let mut buf = Vec::new();
                server.events().set_sink(Box::new(|msg| {
        let mut out = io::stdout().lock();
        if serde_json::to_writer(&mut out, &msg).is_ok() {
            let _ = out.write_all(b"\n");
            let _ = out.flush();
        }
    }));
    loop {
        buf.clear();
        if input.read_until(b'\n', &mut buf)? == 0 {
            return Ok(());         }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let reply = server.handle_text(&mut session, "stdio", line);
        if let Some(body) = reply.body {
            let mut out = stdout.lock();
            serde_json::to_writer(&mut out, &body)?;
            out.write_all(b"\n")?;
            out.flush()?;
        }
    }
}
