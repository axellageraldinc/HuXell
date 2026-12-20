//! TOML-serializable HUD configuration with live reload support.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Orientation {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Position {
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricId {
    FpsCurrent,
    FpsAvg,
    Fps1PercentLow,
    FrametimeMs,
    FrametimeGraph,
    GpuUtil,
    GpuCoreClock,
    GpuMemClock,
    GpuTemp,
    GpuPower,
    GpuVram,
    CpuUtil,
    CpuClocks,
    CpuTemp,
    CpuPower,
    RamUsage,
}

impl MetricId {
    pub const ALL: &'static [(MetricId, &str)] = &[
        (MetricId::FpsCurrent, "FPS"),
        (MetricId::FpsAvg, "FPS Avg"),
        (MetricId::Fps1PercentLow, "1% Low"),
        (MetricId::FrametimeMs, "Frametime"),
        (MetricId::FrametimeGraph, "Frametime Graph"),
        (MetricId::GpuUtil, "GPU Util"),
        (MetricId::GpuCoreClock, "GPU Core Clock"),
        (MetricId::GpuMemClock, "GPU Mem Clock"),
        (MetricId::GpuTemp, "GPU Temp"),
        (MetricId::GpuPower, "GPU Power"),
        (MetricId::GpuVram, "GPU VRAM"),
        (MetricId::CpuUtil, "CPU Util"),
        (MetricId::CpuClocks, "CPU Clocks"),
        (MetricId::CpuTemp, "CPU Temp"),
        (MetricId::CpuPower, "CPU Power"),
        (MetricId::RamUsage, "RAM"),
    ];

    pub fn label(self) -> &'static str {
        MetricId::ALL
            .iter()
            .find(|(id, _)| *id == self)
            .map(|(_, l)| *l)
            .unwrap_or("?")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricEntry {
    pub id: MetricId,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub orientation: Orientation,
    pub position: Position,
    pub offset_x: i32,
    pub offset_y: i32,
    pub background_alpha: f32,
    pub font_size: f32,
    pub corner_radius: f32,
    pub padding: f32,
    pub auto_show_on_game: bool,
    /// Global shortcut for `huxell-ctl toggle`, written into the KWin script.
    pub hotkey_toggle: String,
    /// Global shortcut for `huxell-ctl telemetry-toggle`, written into the KWin script.
    #[serde(default = "default_hotkey_telemetry")]
    pub hotkey_telemetry: String,
    /// Global shortcut for `huxell-ctl screenshot`, written into the KWin script.
    #[serde(default = "default_hotkey_screenshot")]
    pub hotkey_screenshot: String,
    /// Global shortcut for `huxell-ctl record-toggle`, written into the KWin script.
    #[serde(default = "default_hotkey_recording")]
    pub hotkey_recording: String,
    pub poll_interval_ms: u64,
    /// FPS/frametime text update interval. 0 = follow `poll_interval_ms`.
    pub frame_stats_interval_ms: u64,
    pub graph_interval_ms: u64,
    pub frametime_graph_samples: usize,
    pub metrics: Vec<MetricEntry>,
    pub telemetry: TelemetryConfig,
    /// Screenshot + standalone (video-only) capture driven by gpu-screen-recorder.
    pub capture: CaptureConfig,
}

/// On-demand screenshot & standalone recording settings (all gsr-backed).
/// Zero overhead when nothing is triggered — gsr is only spawned on hotkey press.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureConfig {
    /// Directory for screenshots. `~` is expanded; created on demand.
    pub screenshot_dir: String,
    /// Screenshot file extension (`png` or `jpg`).
    pub screenshot_format: String,
    /// Directory for standalone recordings. `~` is expanded; created on demand.
    pub video_dir: String,
    /// Monitor/output passed to `gpu-screen-recorder -w`. Empty = fall back to
    /// `telemetry.video_output` (then `"DP-3"`).
    pub capture_output: String,
    /// Target recording framerate (`-f`).
    pub video_fps: u32,
    /// Video codec (`-k`, e.g. `"hevc"`, `"h264"`, `"av1"`).
    pub video_codec: String,
    /// Video quality preset (`-q`, e.g. `"very_high"`, `"ultra"`).
    pub video_quality: String,
    /// Record audio from `audio_source` into standalone recordings.
    pub record_audio: bool,
    /// Audio source for `-a` (e.g. `"default_output"`, `"default_input"`).
    pub audio_source: String,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        CaptureConfig {
            screenshot_dir: "~/Pictures/huxell".to_string(),
            screenshot_format: "png".to_string(),
            video_dir: "~/Videos/huxell".to_string(),
            capture_output: String::new(),
            video_fps: 60,
            video_codec: "hevc".to_string(),
            video_quality: "very_high".to_string(),
            record_audio: true,
            audio_source: "default_output".to_string(),
        }
    }
}

impl CaptureConfig {
    /// Effective `-w` capture target for screenshots/standalone recordings.
    pub fn effective_output(&self, telemetry: &TelemetryConfig) -> String {
        if !self.capture_output.is_empty() {
            self.capture_output.clone()
        } else if !telemetry.video_output.is_empty() {
            telemetry.video_output.clone()
        } else {
            "DP-3".to_string()
        }
    }
}

/// Ultra-lightweight per-session telemetry logging (all off by default).
/// When enabled, writes `<path>/<session>_meta.json`, `<session>_metrics.csv`
/// and `<session>_frametimes.csv`, all on the existing `poll_interval_ms` tick.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TelemetryConfig {
    pub enabled: bool,
    /// Directory for the per-session files. `~` is expanded; created on demand.
    pub path: String,
    /// Row cadence in ms. 0 = one row per sensor poll tick. Minimum 250.
    pub interval_ms: u64,
    /// Write a header row when creating a new metrics file.
    pub header: bool,
    /// Also log raw per-frame `timestamp_ns,frametime_ms` rows.
    pub log_raw_frametimes: bool,
    /// Record synchronized screen video via `gpu-screen-recorder` during telemetry sessions.
    pub record_video: bool,
    /// Monitor/output passed to `gpu-screen-recorder -w` (e.g. `"DP-3"`, `"screen"`).
    pub video_output: String,
    /// Target recording framerate (`-f`).
    pub video_fps: u32,
    /// Video codec (`-k`, e.g. `"hevc"`, `"h264"`, `"av1"`).
    pub video_codec: String,
    /// Video quality preset (`-q`, e.g. `"very_high"`, `"ultra"`).
    pub video_quality: String,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        TelemetryConfig {
            enabled: false,
            path: "~/.local/state/huxell".to_string(),
            interval_ms: 0,
            header: true,
            log_raw_frametimes: true,
            record_video: false,
            video_output: "DP-3".to_string(),
            video_fps: 60,
            video_codec: "hevc".to_string(),
            video_quality: "very_high".to_string(),
        }
    }
}

fn default_hotkey_telemetry() -> String {
    "Alt+F11".to_string()
}

fn default_hotkey_screenshot() -> String {
    "Alt+F10".to_string()
}

fn default_hotkey_recording() -> String {
    "Alt+F9".to_string()
}

impl Default for Config {
    fn default() -> Self {
        let default_order = [
            MetricId::FpsCurrent,
            MetricId::FpsAvg,
            MetricId::Fps1PercentLow,
            MetricId::FrametimeMs,
            MetricId::FrametimeGraph,
            MetricId::GpuUtil,
            MetricId::GpuCoreClock,
            MetricId::GpuMemClock,
            MetricId::GpuTemp,
            MetricId::GpuPower,
            MetricId::GpuVram,
            MetricId::CpuUtil,
            MetricId::CpuClocks,
            MetricId::CpuTemp,
            MetricId::CpuPower,
            MetricId::RamUsage,
        ];
        Config {
            orientation: Orientation::Vertical,
            position: Position::TopLeft,
            offset_x: 12,
            offset_y: 12,
            background_alpha: 0.88,
            font_size: 15.0,
            corner_radius: 6.0,
            padding: 10.0,
            auto_show_on_game: true,
            hotkey_toggle: "Alt+F12".to_string(),
            hotkey_telemetry: default_hotkey_telemetry(),
            hotkey_screenshot: default_hotkey_screenshot(),
            hotkey_recording: default_hotkey_recording(),
            poll_interval_ms: 250,
            frame_stats_interval_ms: 0,
            graph_interval_ms: 100,
            frametime_graph_samples: 120,
            telemetry: TelemetryConfig::default(),
            capture: CaptureConfig::default(),
            metrics: default_order
                .into_iter()
                .map(|id| MetricEntry {
                    id,
                    enabled: id != MetricId::FpsAvg
                        && id != MetricId::Fps1PercentLow
                        && id != MetricId::GpuMemClock,
                })
                .collect(),
        }
    }
}

impl Config {
    pub fn load(path: &std::path::Path) -> std::io::Result<Config> {
        let text = std::fs::read_to_string(path)?;
        toml::from_str(&text)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_roundtrips_through_toml() {
        let cfg = Config::default();
        let text = toml::to_string(&cfg).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.orientation, cfg.orientation);
        assert_eq!(back.position, cfg.position);
        assert_eq!(back.metrics.len(), cfg.metrics.len());
        assert_eq!(back.metrics[0].id, MetricId::FpsCurrent);
    }

    #[test]
    fn partial_file_gets_defaults() {
        let cfg: Config = toml::from_str("[metrics]\n").unwrap_or_else(|_| {
            // serde(default) on the struct: missing fields filled from Default
            toml::from_str("").unwrap()
        });
        assert_eq!(cfg.font_size, 15.0);
    }

    #[test]
    fn metric_reorder_preserved() {
        let cfg: Config = toml::from_str(
            "[[metrics]]\nid = \"GpuUtil\"\nenabled = true\n\n[[metrics]]\nid = \"FpsCurrent\"\nenabled = true\n",
        )
        .unwrap();
        assert_eq!(cfg.metrics[0].id, MetricId::GpuUtil);
        assert_eq!(cfg.metrics[1].id, MetricId::FpsCurrent);
    }
}
