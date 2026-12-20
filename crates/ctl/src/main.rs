//! huxell-ctl: send toggle/show/hide/quit to the running overlay daemon.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!(
            "usage: huxell-ctl <toggle|telemetry-toggle|screenshot|record-toggle|show|hide|auto|status|quit>"
        );
        std::process::exit(2);
    });
    if !matches!(
        arg.as_str(),
        "toggle"
            | "telemetry-toggle"
            | "screenshot"
            | "record-toggle"
            | "show"
            | "hide"
            | "auto"
            | "status"
            | "quit"
    ) {
        eprintln!(
            "usage: huxell-ctl <toggle|telemetry-toggle|screenshot|record-toggle|show|hide|auto|status|quit>"
        );
        std::process::exit(2);
    }
    let mut stream = match UnixStream::connect("/tmp/huxell.sock") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("huxell-ctl: overlay not running ({e})");
            std::process::exit(1);
        }
    };
    if let Err(e) = stream.write_all(format!("{arg}\n").as_bytes()) {
        eprintln!("huxell-ctl: send failed: {e}");
        std::process::exit(1);
    }
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    let _ = reader.read_line(&mut reply);
    let trimmed = reply.trim();
    if arg == "status" {
        println!("{trimmed}");
        return;
    }
    if trimmed != "ok" {
        eprintln!("huxell-ctl: daemon rejected command");
        std::process::exit(1);
    }
}
