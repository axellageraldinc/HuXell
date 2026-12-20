//! One-shot session metadata (`<session>_meta.json`), written at session start,
//! updated when a game starts, and rewritten with end-of-session summary on drop.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::gpu;

/// Env-var prefixes worth recording for a game process (never PATH/tokens).
const ENV_PREFIXES: [&str; 12] = [
    "PROTON_", "VKD3D_", "DXVK_", "WINE", "WINEDEBUG", "HUXELL", "MANGOHUD", "GAMESCOPE",
    "SDL_", "ENABLE_", "__NV_", "__GL_",
];

pub struct SessionMeta {
    value: Value,
    path: PathBuf,
    started: Instant,
    start_epoch_ms: u64,
    xid_baseline: u64,
    oom_baseline: u64,
    game_pid_logged: u32,
    bg_start: crate::bg_snapshot::BackgroundSnapshot,
}

fn epoch_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn epoch_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Days since Unix epoch -> (y, m, d) — Howard Hinnant's civil_from_days.
pub fn civil_from_days(z: i64) -> (i64, u64, u64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

fn local_iso(epoch: u64) -> String {
    // Local time via localtime_r
    let secs = epoch as i64;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&secs, &mut tm);
    }
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Unique-per-launch session id: `huxell-<yyyy-mm-dd>_<hhmm>`.
pub fn session_id() -> String {
    let epoch = epoch_now();
    let secs_of_day = epoch % 86400;
    let (y, m, d) = civil_from_days(epoch as i64 / 86400);
    format!(
        "huxell-{:04}-{:02}-{:02}_{:02}{:02}",
        y,
        m,
        d,
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60
    )
}

fn file_str(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn os_pretty_name() -> String {
    let s = file_str("/etc/os-release");
    for line in s.lines() {
        if let Some(v) = line.strip_prefix("PRETTY_NAME=") {
            return v.trim_matches('"').to_string();
        }
    }
    String::new()
}

fn cpu_model() -> String {
    file_str("/proc/cpuinfo")
        .lines()
        .find_map(|l| l.strip_prefix("model name\t"))
        .map(|v| v.trim_start_matches(':').trim().to_string())
        .unwrap_or_default()
}

fn cpu_core_counts() -> (u32, u32) {
    let s = file_str("/proc/cpuinfo");
    let logical = s.lines().filter(|l| l.starts_with("processor")).count() as u32;
    // Physical cores: distinct (physical id, core id) pairs
    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut phys_id = String::new();
    let mut core_id: String;
    for line in s.lines() {
        if let Some(v) = line.strip_prefix("physical id") {
            phys_id = v.split(':').nth(1).unwrap_or("").trim().to_string();
        } else if let Some(v) = line.strip_prefix("core id") {
            core_id = v.split(':').nth(1).unwrap_or("").trim().to_string();
            seen.insert((phys_id.clone(), core_id));
        }
    }
    (seen.len() as u32, logical)
}

fn first_sysfs_str(cands: &[&str]) -> String {
    for p in cands {
        let s = file_str(p);
        let t = s.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    String::new()
}

fn dmesg_counts() -> (u64, u64) {
    // (Xid lines, oom-killer lines); empty strings when dmesg is unreadable.
    let out = std::process::Command::new("dmesg")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output();
    let Ok(o) = out else { return (0, 0) };
    if !o.status.success() {
        return (0, 0);
    }
    let s = String::from_utf8_lossy(&o.stdout);
    let xid = s.lines().filter(|l| l.contains("Xid")).count() as u64;
    let oom = s
        .lines()
        .filter(|l| l.contains("oom-killer") || l.contains("Out of memory"))
        .count() as u64;
    (xid, oom)
}

fn gpu_static_json() -> Value {
    match gpu::read_gpu_static() {
        Some(g) => json!({
            "name": g.name,
            "driver_version": g.driver_version,
            "vbios_version": g.vbios_version,
            "vram_total_mib": g.vram_total_mb,
            "bar1_total_mib": g.bar1_total_mb,
            "pcie_max_gen": g.pcie_max_gen,
            "pcie_max_width": g.pcie_max_width,
            "thermal_slowdown_c": g.thermal_slowdown_c,
            "thermal_shutdown_c": g.thermal_shutdown_c,
            "power_limit_default_w": g.power_limit_default_w,
            "power_limit_w": g.power_limit_w,
        }),
        None => json!({}),
    }
}

fn game_env_json(pid: u32) -> Value {
    let mut env_map = serde_json::Map::new();
    if let Ok(s) = fs::read(format!("/proc/{pid}/environ")) {
        for entry in s.split(|b| *b == 0) {
            if entry.is_empty() {
                continue;
            }
            let kv = String::from_utf8_lossy(entry);
            let Some((k, v)) = kv.split_once('=') else { continue };
            if k == "SteamAppId" || ENV_PREFIXES.iter().any(|p| k.starts_with(p)) {
                env_map.insert(k.to_string(), Value::String(v.to_string()));
            }
        }
    }
    Value::Object(env_map)
}

fn game_json(pid: u32) -> Value {
    if pid == 0 {
        return json!({ "pid": 0 });
    }
    let comm = file_str(&format!("/proc/{pid}/comm")).trim().to_string();
    let exe = fs::read_link(format!("/proc/{pid}/exe"))
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    json!({
        "pid": pid,
        "comm": comm,
        "exe": exe,
        "env": game_env_json(pid),
    })
}

fn library_disk_json() -> Value {
    let mut out = serde_json::Map::new();
    for mount in ["/mnt/nvme-games", "/"] {
        if !Path::new(mount).exists() {
            continue;
        }
        let Ok(cpath) = std::ffi::CString::new(mount) else {
            continue;
        };
        let mut buf = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        let rc = unsafe { libc::statvfs(cpath.as_ptr(), buf.as_mut_ptr()) };
        if rc != 0 {
            continue;
        }
        let v = unsafe { buf.assume_init() };
        out.insert(
            mount.to_string(),
            json!({
                "total_bytes": v.f_blocks * v.f_frsize,
                "free_bytes": v.f_bfree * v.f_frsize,
                "avail_bytes": v.f_bavail * v.f_frsize,
            }),
        );
        break; // first existing mount only
    }
    Value::Object(out)
}

impl SessionMeta {
    /// Collect one-shot metadata and write `<dir>/<session_id>_meta.json`.
    pub fn start(cfg: &crate::config::Config, dir: &Path, session_id: &str) -> SessionMeta {
        let start_epoch_ms = epoch_ms_now();
        let epoch = start_epoch_ms / 1000;
        let (phys, logical) = cpu_core_counts();
        let (xid, oom) = dmesg_counts();
        let ram = crate::ram::read().ok();
        let bg_start = crate::bg_snapshot::BackgroundSnapshot::capture();

        let value = json!({
            "session_id": session_id,
            "huxell_version": env!("CARGO_PKG_VERSION"),
            "start_utc": local_iso(epoch),
            "start_epoch_s": epoch,
            "start_epoch_ms": start_epoch_ms,
            "config": {
                "poll_interval_ms": cfg.poll_interval_ms,
                "frame_stats_interval_ms": cfg.frame_stats_interval_ms,
                "graph_interval_ms": cfg.graph_interval_ms,
            },
            "os": {
                "pretty_name": os_pretty_name(),
                "kernel": file_str("/proc/sys/kernel/osrelease").trim().to_string(),
                "hostname": file_str("/proc/sys/kernel/hostname").trim().to_string(),
            },
            "cpu": {
                "model": cpu_model(),
                "physical_cores": phys,
                "logical_cores": logical,
                "governor": first_sysfs_str(&[
                    "/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor",
                ]),
                "epp": first_sysfs_str(&[
                    "/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference",
                ]),
                "power_profile": std::process::Command::new("powerprofilesctl")
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .unwrap_or_default(),
            },
            "memory": {
                "ram_total_gib": ram.as_ref().map(|r| r.total_gib),
                "swap_total_gib": ram.as_ref().map(|r| r.swap_total_gib),
            },
            "gpu": gpu_static_json(),
            "disk": library_disk_json(),
            "game": { "pid": 0 },
            "video": Value::Null,
            "background_snapshot": bg_start.to_start_json(),
            "session_end": Value::Null,
            "_baseline": { "xid": xid, "oom": oom },
        });

        let path = dir.join(format!("{session_id}_meta.json"));
        let _ = fs::create_dir_all(dir);
        let _ = fs::write(&path, serde_json::to_string_pretty(&value).unwrap_or_default());

        SessionMeta {
            value,
            path,
            started: Instant::now(),
            start_epoch_ms,
            xid_baseline: xid,
            oom_baseline: oom,
            game_pid_logged: 0,
            bg_start,
        }
    }

    pub fn start_epoch_ms(&self) -> u64 {
        self.start_epoch_ms
    }

    pub fn set_video(&mut self, video: Value) {
        self.value["video"] = video;
        self.persist();
    }

    /// Fill in the game section when a live game process appears (rewrites the file).
    pub fn note_game(&mut self, pid: u32) {
        if pid == 0 || pid == self.game_pid_logged {
            return;
        }
        if fs::read_to_string(format!("/proc/{pid}/comm")).is_err() {
            return;
        }
        self.game_pid_logged = pid;
        self.value["game"] = game_json(pid);
        self.persist();
    }

    /// End-of-session summary; called on drop.
    pub fn finish(&mut self, total_frames: u64, last_fps_avg: f64, last_fps_1pct: f64, last_fps_0p1: f64) {
        let (xid, oom) = dmesg_counts();
        let epoch = epoch_now();
        let duration_s = self.started.elapsed().as_secs_f64();
        let bg_end = crate::bg_snapshot::BackgroundSnapshot::capture();
        let bg_summary = crate::bg_snapshot::compute_summary_json(&self.bg_start, &bg_end, duration_s);
        self.value["session_end"] = json!({
            "end_utc": local_iso(epoch),
            "end_epoch_s": epoch,
            "duration_s": self.started.elapsed().as_secs(),
            "total_frames": total_frames,
            "overall_fps_avg": last_fps_avg,
            "overall_fps_1pct_low": last_fps_1pct,
            "overall_fps_0p1pct_low": last_fps_0p1,
            "new_xid_count": xid.saturating_sub(self.xid_baseline),
            "new_oom_count": oom.saturating_sub(self.oom_baseline),
            "background_summary": bg_summary,
        });
        self.persist();
    }

    fn persist(&self) {
        let _ = fs::write(
            &self.path,
            serde_json::to_string_pretty(&self.value).unwrap_or_default(),
        );
    }
}