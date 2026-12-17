//! On-demand `gpu-screen-recorder` lifecycle tied to telemetry sessions.
//!
//! Zero cost when `telemetry.record_video` is `false` (nothing is spawned).
//! When active, spawns `gpu-screen-recorder` writing `<session>.mp4` and stops
//! it cleanly on drop via `SIGINT` so the MP4 `moov` atom is finalized.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::TelemetryConfig;

const STOP_TIMEOUT: Duration = Duration::from_secs(3);
const POLL_STEP: Duration = Duration::from_millis(50);

fn epoch_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub struct GsrRecorder {
    child: Child,
    output_path: PathBuf,
    spawn_epoch_ms: u64,
    first_bytes_epoch_ms: Option<u64>,
    fps: u32,
    output: String,
    codec: String,
}

impl GsrRecorder {
    /// Start `gpu-screen-recorder` if `cfg.record_video` is enabled.
    /// Fail-safe: logs a warning and returns `None` if spawning fails.
    pub fn start(cfg: &TelemetryConfig, output_path: &Path) -> Option<Self> {
        if !cfg.record_video {
            return None;
        }
        let fps_num = cfg.video_fps.max(1);
        let fps = fps_num.to_string();
        let spawn_epoch_ms = epoch_ms_now();
        let child = Command::new("gpu-screen-recorder")
            .arg("-w")
            .arg(&cfg.video_output)
            .arg("-f")
            .arg(&fps)
            .arg("-k")
            .arg(&cfg.video_codec)
            .arg("-bm")
            .arg("qp")
            .arg("-q")
            .arg(&cfg.video_quality)
            .arg("-cursor")
            .arg("no")
            .arg("-o")
            .arg(output_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

        match child {
            Ok(child) => {
                eprintln!("huxell: telemetry video -> {}", output_path.display());
                let first_bytes_epoch_ms = std::fs::metadata(output_path)
                    .ok()
                    .filter(|m| m.len() > 0)
                    .map(|_| epoch_ms_now());
                Some(GsrRecorder {
                    child,
                    output_path: output_path.to_path_buf(),
                    spawn_epoch_ms,
                    first_bytes_epoch_ms,
                    fps: fps_num,
                    output: cfg.video_output.clone(),
                    codec: cfg.video_codec.clone(),
                })
            }
            Err(e) => {
                eprintln!("huxell: telemetry: failed to start gpu-screen-recorder: {e}");
                None
            }
        }
    }

    /// Non-blocking check for when the output MP4 first becomes non-empty on disk.
    /// Returns `true` the first time non-zero bytes are observed.
    pub fn poll_first_bytes(&mut self) -> bool {
        if self.first_bytes_epoch_ms.is_some() {
            return false;
        }
        if std::fs::metadata(&self.output_path)
            .map(|m| m.len() > 0)
            .unwrap_or(false)
        {
            self.first_bytes_epoch_ms = Some(epoch_ms_now());
            return true;
        }
        false
    }

    /// Build the `video` metadata object for `_meta.json`.
    pub fn meta_json(&self, session_start_epoch_ms: u64) -> serde_json::Value {
        let file = self
            .output_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let offset_from_session_start_ms =
            self.spawn_epoch_ms as i64 - session_start_epoch_ms as i64;
        serde_json::json!({
            "file": file,
            "spawn_epoch_ms": self.spawn_epoch_ms,
            "first_bytes_epoch_ms": self.first_bytes_epoch_ms,
            "offset_from_session_start_ms": offset_from_session_start_ms,
            "fps": self.fps,
            "output": self.output,
            "codec": self.codec,
        })
    }
}

impl Drop for GsrRecorder {
    fn drop(&mut self) {
        let pid = self.child.id() as libc::pid_t;
        if pid > 0 {
            // SIGINT tells gpu-screen-recorder to finalize the MP4 moov atom.
            unsafe {
                libc::kill(pid, libc::SIGINT);
            }
        }
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(POLL_STEP);
                }
                Err(_) => return,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_returns_none() {
        let cfg = TelemetryConfig::default();
        assert!(!cfg.record_video);
        assert!(GsrRecorder::start(&cfg, Path::new("/tmp/huxell-noop.mp4")).is_none());
    }
}
