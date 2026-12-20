//! Unix socket control server: `huxell-ctl` connects here with commands
//! (toggle/show/hide/quit). Config live-reload is done by mtime polling in main loop.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

pub const SOCKET_PATH: &str = "/tmp/huxell.sock";

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Toggle,
    TelemetryToggle,
    Screenshot,
    RecordToggle,
    Show,
    Hide,
    Auto,
    Status,
    Quit,
}

impl Command {
    fn parse(s: &str) -> Option<Command> {
        match s.trim() {
            "toggle" => Some(Command::Toggle),
            "telemetry-toggle" => Some(Command::TelemetryToggle),
            "screenshot" => Some(Command::Screenshot),
            "record-toggle" => Some(Command::RecordToggle),
            "show" => Some(Command::Show),
            "hide" => Some(Command::Hide),
            "auto" => Some(Command::Auto),
            "status" => Some(Command::Status),
            "quit" => Some(Command::Quit),
            _ => None,
        }
    }
}

pub struct ControlServer {
    listener: UnixListener,
    #[allow(dead_code)]
    config_path: PathBuf,
}

impl ControlServer {
    pub fn new(config_path: PathBuf) -> std::io::Result<Self> {
        let _ = std::fs::remove_file(SOCKET_PATH);
        let listener = UnixListener::bind(SOCKET_PATH)?;
        listener.set_nonblocking(true)?;
        Ok(ControlServer {
            listener,
            config_path,
        })
    }

    /// Non-blocking poll: drain pending connections, return commands.
    pub fn poll(&self, is_shown: bool) -> Vec<Command> {
        let mut cmds = Vec::new();
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).ok();
                    stream
                        .set_read_timeout(Some(std::time::Duration::from_millis(500)))
                        .ok();
                    match Self::read_command(&stream) {
                        Some(Command::Status) => {
                            let mut s = stream;
                            let msg = if is_shown { b"shown\n" as &[u8] } else { b"hidden\n" };
                            let _ = s.write_all(msg);
                        }
                        Some(cmd) => {
                            let mut s = stream;
                            let _ = s.write_all(b"ok\n");
                            cmds.push(cmd);
                        }
                        None => {
                            let mut s = stream;
                            let _ = s.write_all(b"err\n");
                        }
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        cmds
    }

    fn read_command(stream: &UnixStream) -> Option<Command> {
        let mut reader = BufReader::new(stream.try_clone().ok()?);
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Command::parse(&line),
        }
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(SOCKET_PATH);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        assert_eq!(Command::parse("toggle\n"), Some(Command::Toggle));
        assert_eq!(Command::parse("telemetry-toggle\n"), Some(Command::TelemetryToggle));
        assert_eq!(Command::parse("screenshot"), Some(Command::Screenshot));
        assert_eq!(Command::parse(" record-toggle "), Some(Command::RecordToggle));
        assert_eq!(Command::parse("show"), Some(Command::Show));
        assert_eq!(Command::parse(" hide "), Some(Command::Hide));
        assert_eq!(Command::parse("quit"), Some(Command::Quit));
        assert_eq!(Command::parse("bogus"), None);
    }

    #[test]
    fn client_send_roundtrip() {
        let dir = std::env::temp_dir().join("huxell-test-cfg");
        std::fs::create_dir_all(&dir).unwrap();
        let server = ControlServer::new(dir.join("config.toml")).unwrap();
        std::thread::spawn(|| {
            let mut s = UnixStream::connect(SOCKET_PATH).unwrap();
            s.write_all(b"toggle\n").unwrap();
            let mut buf = String::new();
            BufReader::new(&mut s).read_line(&mut buf).unwrap();
            assert_eq!(buf.trim(), "ok");
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
        let cmds = server.poll(false);
        assert!(cmds.contains(&Command::Toggle));
    }
}
