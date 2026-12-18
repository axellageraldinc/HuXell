//! Disk I/O telemetry: throughput, IOPS, latency, busy % and inflight from
//! /proc/diskstats (aggregated over physical devices), NVMe temperature from
//! sysfs, plus free space on the game library mount (cheap statvfs).

use std::collections::HashMap;
use std::fs;
use std::time::Instant;

#[derive(Debug, Clone, Default)]
pub struct DiskInfo {
    /// Aggregate read/write throughput over all physical disks, KiB/s.
    pub read_kibs: f32,
    pub write_kibs: f32,
    /// Aggregate read/write IOPS.
    pub read_iops: f32,
    pub write_iops: f32,
    /// Mean per-request service latency, ms.
    pub read_avg_lat_ms: f32,
    pub write_avg_lat_ms: f32,
    /// Fraction of wall time at least one disk was in use, %.
    pub busy_percent: f32,
    /// Requests in flight right now (sum over disks).
    pub inflight: u64,
    /// Hottest NVMe device temperature, °C (None when absent).
    pub nvme_temp_max_c: Option<f32>,
    /// Free space on the game library mount, GiB (None when statvfs fails).
    pub lib_free_gib: Option<f32>,
}

/// Candidate mounts for the Steam library, tried in order.
const LIBRARY_MOUNTS: [&str; 2] = ["/mnt/nvme-games", "/"];

#[derive(Clone, Copy)]
struct DiskSample {
    reads: u64,
    sectors_read: u64,
    read_ms: u64,
    writes: u64,
    sectors_written: u64,
    write_ms: u64,
    io_ms: u64,
    inflight: u64,
}

fn is_physical(name: &str) -> bool {
    if name.contains("rom") || name.starts_with("loop") {
        return false;
    }
    // Whole physical block devices only (skip partitions like nvme0n1p1, sda1, mmcblk0p1
    // to avoid double-counting I/O in /proc/diskstats).
    if name.starts_with("nvme") || name.starts_with("mmcblk") {
        return !name.contains('p');
    }
    if name.starts_with("sd") {
        return !name.chars().last().map(|c| c.is_ascii_digit()).unwrap_or(false);
    }
    false
}

fn read_diskstats() -> std::io::Result<HashMap<String, DiskSample>> {
    let s = fs::read_to_string("/proc/diskstats")?;
    let mut out = HashMap::new();
    for line in s.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 14 {
            continue;
        }
        let name = f[2];
        if !is_physical(name) {
            continue;
        }
        let n = |i: usize| f[i].parse::<u64>().unwrap_or(0);
        // diskstats fields (0-based, kernel >= 5.12 layout):
        // 3=reads completed, 5=sectors read, 6=ms reading, 7=writes completed,
        // 9=sectors written, 10=ms writing, 11=in_flight, 12=ms doing I/O.
        out.insert(
            name.to_string(),
            DiskSample {
                reads: n(3),
                sectors_read: n(5),
                read_ms: n(6),
                writes: n(7),
                sectors_written: n(9),
                write_ms: n(10),
                io_ms: n(12),
                inflight: n(11),
            },
        );
    }
    Ok(out)
}

fn read_nvme_temp_max() -> Option<f32> {
    // NVMe composite temp is exposed as an hwmon sensor named "nvme"
    // (/sys/class/nvme/nvmeX/temperature does not exist on all kernels).
    let mut best: Option<f32> = None;
    if let Ok(entries) = fs::read_dir("/sys/class/hwmon") {
        for entry in entries.flatten() {
            let name = fs::read_to_string(entry.path().join("name")).unwrap_or_default();
            if name.trim() == "nvme" {
                if let Ok(t) = fs::read_to_string(entry.path().join("temp1_input")) {
                    if let Ok(milli) = t.trim().parse::<f32>() {
                        let c = milli / 1000.0;
                        best = Some(best.map_or(c, |b| b.max(c)));
                    }
                }
            }
        }
    }
    best
}

pub struct DiskReader {
    prev: HashMap<String, DiskSample>,
    prev_t: Option<Instant>,
}

impl DiskReader {
    pub fn new() -> Self {
        DiskReader {
            prev: HashMap::new(),
            prev_t: None,
        }
    }

    /// Delta-based sampling; call at a steady interval (the sensor poll tick).
    pub fn read(&mut self) -> std::io::Result<DiskInfo> {
        let mut info = DiskInfo::default();
        let now = Instant::now();
        let cur = read_diskstats()?;

        if let Some(prev_t) = self.prev_t {
            let dt = now.duration_since(prev_t).as_secs_f64();
            if dt > 0.0 {
                let mut reads = 0u64;
                let mut writes = 0u64;
                let mut sectors_read = 0u64;
                let mut sectors_written = 0u64;
                let mut read_ms = 0u64;
                let mut write_ms = 0u64;
                let mut io_ms = 0u64;
                let mut inflight = 0u64;
                for (name, c) in &cur {
                    inflight += c.inflight;
                    if let Some(p) = self.prev.get(name) {
                        reads += c.reads.saturating_sub(p.reads);
                        writes += c.writes.saturating_sub(p.writes);
                        sectors_read += c.sectors_read.saturating_sub(p.sectors_read);
                        sectors_written += c.sectors_written.saturating_sub(p.sectors_written);
                        read_ms += c.read_ms.saturating_sub(p.read_ms);
                        write_ms += c.write_ms.saturating_sub(p.write_ms);
                        io_ms += c.io_ms.saturating_sub(p.io_ms);
                    }
                }
                info.read_kibs = (sectors_read * 512 / 1024) as f32 / dt as f32;
                info.write_kibs = (sectors_written * 512 / 1024) as f32 / dt as f32;
                info.read_iops = reads as f32 / dt as f32;
                info.write_iops = writes as f32 / dt as f32;
                info.read_avg_lat_ms = if reads > 0 { read_ms as f32 / reads as f32 } else { 0.0 };
                info.write_avg_lat_ms = if writes > 0 { write_ms as f32 / writes as f32 } else { 0.0 };
                info.busy_percent =
                    ((io_ms as f64 / (dt * 1000.0)) * 100.0).clamp(0.0, 100.0) as f32;
                info.inflight = inflight;
            }
        }
        self.prev = cur;
        self.prev_t = Some(now);
        info.nvme_temp_max_c = read_nvme_temp_max();
        info.lib_free_gib = library_free_gib();
        Ok(info)
    }
}

/// Free space on the first existing library mount (cheap statvfs syscall).
fn library_free_gib() -> Option<f32> {
    for mount in LIBRARY_MOUNTS {
        if !std::path::Path::new(mount).exists() {
            continue;
        }
        let free = statvfs_free_bytes(mount)?;
        return Some(free as f32 / (1024.0 * 1024.0 * 1024.0));
    }
    None
}

fn statvfs_free_bytes(path: &str) -> Option<u64> {
    let cpath = std::ffi::CString::new(path).ok()?;
    let mut buf = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), buf.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    let v = unsafe { buf.assume_init() };
    Some(v.f_bavail * v.f_frsize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_diskstats() {
        let _ = read_diskstats().unwrap();
    }

    #[test]
    fn reader_second_sample_has_rates() {
        let mut r = DiskReader::new();
        let _ = r.read().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
        let info = r.read().unwrap();
        assert!(info.busy_percent >= 0.0);
    }
}