//! RAM + swap + VM telemetry from /proc/meminfo and /proc/vmstat.

use std::fs;
use std::time::Instant;

#[derive(Debug, Clone, Default)]
pub struct RamInfo {
    pub used_gib: f32,
    pub total_gib: f32,
    pub percent: f32,
    pub swap_used_gib: f32,
    pub swap_total_gib: f32,
    /// Detailed breakdown, MiB.
    pub avail_mib: f32,
    pub cached_mib: f32,
    pub buffers_mib: f32,
    pub dirty_mib: f32,
    pub writeback_mib: f32,
    pub shmem_mib: f32,
    pub slab_mib: f32,
    pub swap_used_mib: f32,
    pub swap_free_mib: f32,
    /// Active swap activity (pswpin/pswpout) and major faults, per second.
    pub swap_in_pages_s: f64,
    pub swap_out_pages_s: f64,
    pub pgmajfault_s: f64,
}

/// Snapshot of the vmstat counters we track.
fn read_vmstat() -> (u64, u64, u64) {
    // (pswpin, pswpout, pgmajfault)
    let mut out = (0u64, 0u64, 0u64);
    if let Ok(s) = fs::read_to_string("/proc/vmstat") {
        for line in s.lines() {
            if let Some(v) = line.strip_prefix("pswpin ") {
                out.0 = v.trim().parse().unwrap_or(0);
            } else if let Some(v) = line.strip_prefix("pswpout ") {
                out.1 = v.trim().parse().unwrap_or(0);
            } else if let Some(v) = line.strip_prefix("pgmajfault ") {
                out.2 = v.trim().parse().unwrap_or(0);
            }
        }
    }
    out
}

pub struct RamReader {
    prev_vmstat: Option<(u64, u64, u64)>,
    prev_t: Option<Instant>,
}

impl RamReader {
    pub fn new() -> Self {
        RamReader {
            prev_vmstat: None,
            prev_t: None,
        }
    }

    pub fn read(&mut self) -> std::io::Result<RamInfo> {
        let now = Instant::now();
        let mut info = read()?;
        let vm = read_vmstat();
        if let (Some(p), Some(pt)) = (self.prev_vmstat, self.prev_t) {
            let dt = now.duration_since(pt).as_secs_f64();
            if dt > 0.0 {
                info.swap_in_pages_s = vm.0.saturating_sub(p.0) as f64 / dt;
                info.swap_out_pages_s = vm.1.saturating_sub(p.1) as f64 / dt;
                info.pgmajfault_s = vm.2.saturating_sub(p.2) as f64 / dt;
            }
        }
        self.prev_vmstat = Some(vm);
        self.prev_t = Some(now);
        Ok(info)
    }
}

pub fn read() -> std::io::Result<RamInfo> {
    let s = fs::read_to_string("/proc/meminfo")?;
    let get = |key: &str| -> Option<f64> {
        s.lines().find_map(|l| {
            let rest = l.strip_prefix(key)?;
            rest.trim_end_matches("kB").trim().parse::<f64>().ok()
        })
    };
    let kib = |key: &str| get(key).unwrap_or(0.0) / 1024.0; // KiB -> MiB
    let total = get("MemTotal:").ok_or_else(|| std::io::Error::other("no MemTotal"))?;
    let avail = get("MemAvailable:").unwrap_or(total);
    let used_kib = (total - avail).max(0.0);
    let swap_total = get("SwapTotal:").unwrap_or(0.0);
    let swap_free = get("SwapFree:").unwrap_or(swap_total);
    let swap_used = (swap_total - swap_free).max(0.0);
    Ok(RamInfo {
        used_gib: (used_kib / 1024.0 / 1024.0) as f32,
        total_gib: (total / 1024.0 / 1024.0) as f32,
        percent: (used_kib / total * 100.0) as f32,
        swap_used_gib: (swap_used / 1024.0 / 1024.0) as f32,
        swap_total_gib: (swap_total / 1024.0 / 1024.0) as f32,
        avail_mib: (avail / 1024.0) as f32,
        cached_mib: kib("Cached:") as f32,
        buffers_mib: kib("Buffers:") as f32,
        dirty_mib: kib("Dirty:") as f32,
        writeback_mib: kib("Writeback:") as f32,
        shmem_mib: kib("Shmem:") as f32,
        slab_mib: kib("Slab:") as f32,
        swap_used_mib: (swap_used / 1024.0) as f32,
        swap_free_mib: (swap_free / 1024.0) as f32,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_meminfo() {
        let info = super::read().unwrap();
        assert!(info.total_gib > 1.0);
        assert!(info.percent >= 0.0 && info.percent <= 100.0);
    }

    #[test]
    fn reader_takes_two_samples() {
        let mut r = super::RamReader::new();
        let _ = r.read().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
        let _ = r.read().unwrap();
    }
}