//! `agorpa-mcp`: add it to an AI assistant as an MCP server that runs this command.
//! It talks over standard input and output and reads from AGORPA on this computer only.

use agorpa_mcp::{bus::Bus, protocol::handle};
use std::io::{BufRead, Write};

fn main() {
    if matches!(std::env::args().nth(1).as_deref(), Some("--version" | "-V")) {
        println!("agorpa-mcp {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let Ok(bus) = Bus::new() else {
        eprintln!("agorpa-mcp: could not start");
        std::process::exit(1);
    };
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64)
    };
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(answer) = handle(&line, &bus, now())
            && (writeln!(out, "{answer}").is_err() || out.flush().is_err())
        {
            break;
        }
    }
}
