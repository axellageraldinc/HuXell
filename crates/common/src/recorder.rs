//! On-demand `gpu-screen-recorder` lifecycle tied to telemetry sessions.
//!
//! Zero cost when `telemetry.record_video` is `false` (nothing is spawned).
//! When active, spawns `gpu-screen-recorder` writing `<session>.mp4` and stops
//! it cleanly on drop via `SIGINT` so the MP4 `moov` atom is finalized.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::{CaptureConfig, TelemetryConfig};

const STOP_TIMEOUT: Duration = Duration::from_secs(3);
const POLL_STEP: Duration = Duration::from_millis(50);

fn epoch_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `YYYY-MM-DD_HH-MM-SS` timestamp for capture file names (local time).
pub fn capture_timestamp() -> String {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let secs_of_day = epoch.rem_euclid(86_400);
    let (y, m, d) = crate::meta::civil_from_days(epoch.div_euclid(86_400));
    format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        y,
        m,
        d,
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60
    )
}

/// Expand a leading `~` to `$HOME`.
pub fn expand_tilde(s: &str) -> PathBuf {
    if s == "~" || s.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(s.trim_start_matches('~').trim_start_matches('/'));
        }
    }
    PathBuf::from(s)
}

/// Everything `gpu-screen-recorder` needs for a video capture, decoupled from
/// telemetry so the same lifecycle serves telemetry video and standalone
/// on-demand recordings.
#[derive(Debug, Clone)]
pub struct VideoParams {
    /// Capture source for `-w` (monitor name, `screen`, window id, …).
    pub output: String,
    /// Target framerate (`-f`).
    pub fps: u32,
    /// Codec (`-k`).
    pub codec: String,
    /// Quality preset (`-q`).
    pub quality: String,
    /// Record audio from `audio_source` (`-a` + default opus codec).
    pub audio: bool,
    /// Audio source for `-a`.
    pub audio_source: String,
    /// Draw the cursor (`-cursor`).
    pub cursor: bool,
}

impl VideoParams {
    pub fn from_telemetry(cfg: &TelemetryConfig) -> Self {
        VideoParams {
            output: cfg.video_output.clone(),
            fps: cfg.video_fps.max(1),
            codec: cfg.video_codec.clone(),
            quality: cfg.video_quality.clone(),
            audio: false,
            audio_source: String::new(),
            cursor: false,
        }
    }

    pub fn from_capture(cfg: &CaptureConfig, telemetry: &TelemetryConfig) -> Self {
        VideoParams {
            output: cfg.effective_output(telemetry),
            fps: cfg.video_fps.max(1),
            codec: cfg.video_codec.clone(),
            quality: cfg.video_quality.clone(),
            audio: cfg.record_audio,
            audio_source: cfg.audio_source.clone(),
            cursor: false,
        }
    }
}

fn video_command(params: &VideoParams, output_path: &Path) -> Command {
    let mut cmd = Command::new("gpu-screen-recorder");
    cmd.arg("-w").arg(&params.output);
    cmd.arg("-f").arg(params.fps.to_string());
    cmd.arg("-k").arg(&params.codec);
    cmd.arg("-bm").arg("qp");
    cmd.arg("-q").arg(&params.quality);
    cmd.arg("-cursor").arg(if params.cursor { "yes" } else { "no" });
    if params.audio && !params.audio_source.is_empty() {
        cmd.arg("-a").arg(&params.audio_source);
        cmd.arg("-ac").arg("opus");
    }
    cmd.arg("-o").arg(output_path);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());
    cmd
}

/// Spawn a one-shot screenshot. `gpu-screen-recorder` captures a single frame,
/// writes the file (format follows the output extension) and exits by itself.
pub fn spawn_screenshot(target: &str, output_path: &Path) -> Option<Child> {
    let cmd = Command::new("gpu-screen-recorder")
        .arg("-w")
        .arg(target)
        .arg("-o")
        .arg(output_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match cmd {
        Ok(child) => Some(child),
        Err(e) => {
            eprintln!("huxell: screenshot: failed to start gpu-screen-recorder: {e}");
            None
        }
    }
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
    /// Start a recording with explicit video parameters.
    /// Fail-safe: logs a warning and returns `None` if spawning fails.
    pub fn start_with_params(params: &VideoParams, output_path: &Path) -> Option<Self> {
        let spawn_epoch_ms = epoch_ms_now();
        let child = video_command(params, output_path).spawn();
        match child {
            Ok(child) => {
                eprintln!("huxell: video -> {}", output_path.display());
                let first_bytes_epoch_ms = std::fs::metadata(output_path)
                    .ok()
                    .filter(|m| m.len() > 0)
                    .map(|_| epoch_ms_now());
                Some(GsrRecorder {
                    child,
                    output_path: output_path.to_path_buf(),
                    spawn_epoch_ms,
                    first_bytes_epoch_ms,
                    fps: params.fps,
                    output: params.output.clone(),
                    codec: params.codec.clone(),
                })
            }
            Err(e) => {
                eprintln!("huxell: video: failed to start gpu-screen-recorder: {e}");
                None
            }
        }
    }

    /// Start `gpu-screen-recorder` for telemetry video if `cfg.record_video`.
    pub fn start(cfg: &TelemetryConfig, output_path: &Path) -> Option<Self> {
        if !cfg.record_video {
            return None;
        }
        Self::start_with_params(&VideoParams::from_telemetry(cfg), output_path)
    }

    /// Path the recording is being written to.
    pub fn output_path(&self) -> &Path {
        &self.output_path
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
