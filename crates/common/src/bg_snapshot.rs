//! One-shot background resource snapshot captured ONLY at session start and session end.
//! Never called in the 500ms metrics loop.

use std::collections::HashMap;
use std::fs;

use nvml_wrapper::enums::device::UsedGpuMemory;
use nvml_wrapper::Nvml;
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize)]
pub struct GpuProcessInfo {
    pub pid: u32,
    pub name: String,
    pub vram_mib: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopRamProc {
    pub pid: u32,
    pub name: String,
    pub rss_mib: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopCpuProc {
    pub pid: u32,
    pub name: String,
    pub cpu_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopDiskIoProc {
    pub pid: u32,
    pub name: String,
    pub read_mb: f64,
    pub write_mb: f64,
}

#[derive(Debug, Clone, Default)]
pub struct NetTotals {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ProcRawSample {
    pub pid: u32,
    pub name: String,
    pub rss_mib: f64,
    pub cpu_ticks: u64,
    pub io_bytes: Option<(u64, u64)>,
}

pub struct BackgroundSnapshot {
    pub gpu_processes: Vec<GpuProcessInfo>,
    pub top_ram: Vec<TopRamProc>,
    pub procs: HashMap<u32, ProcRawSample>,
    pub net: NetTotals,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn proc_comm(pid: u32) -> String {
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Query active GPU graphics + compute processes via NVML.
pub fn query_gpu_processes() -> Vec<GpuProcessInfo> {
    let Ok(nvml) = Nvml::init() else {
        return Vec::new();
    };
    let Ok(dev) = nvml.device_by_index(0) else {
        return Vec::new();
    };

    let mut by_pid: HashMap<u32, u32> = HashMap::new();
    let gfx = dev.running_graphics_processes().unwrap_or_default();
    let comp = dev.running_compute_processes().unwrap_or_default();
    for p in gfx.into_iter().chain(comp.into_iter()) {
        let mib = match p.used_gpu_memory {
            UsedGpuMemory::Used(b) => (b / (1024 * 1024)) as u32,
            UsedGpuMemory::Unavailable => 0,
        };
        by_pid
            .entry(p.pid)
            .and_modify(|e| *e = (*e).max(mib))
            .or_insert(mib);
    }

    let mut out: Vec<GpuProcessInfo> = by_pid
        .into_iter()
        .map(|(pid, vram_mib)| GpuProcessInfo {
            pid,
            name: proc_comm(pid),
            vram_mib,
        })
        .collect();
    out.sort_by(|a, b| b.vram_mib.cmp(&a.vram_mib).then_with(|| a.pid.cmp(&b.pid)));
    out
}

/// Parse `/proc/<pid>/stat` into `(comm, cpu_ticks, rss_pages)`.
pub fn parse_proc_stat(content: &str) -> Option<(String, u64, u64)> {
    let open = content.find('(')?;
    let close = content.rfind(')')?;
    if close <= open {
        return None;
    }
    let name = content[open + 1..close].to_string();
    let rest: Vec<&str> = content[close + 1..].split_whitespace().collect();
    // After ')': index 0 is state (field 3).
    // utime = field 14 -> index 11; stime = field 15 -> index 12; rss = field 24 -> index 21.
    if rest.len() <= 21 {
        return None;
    }
    let utime: u64 = rest[11].parse().ok()?;
    let stime: u64 = rest[12].parse().ok()?;
    let rss_pages: u64 = rest[21].parse().ok()?;
    Some((name, utime.saturating_add(stime), rss_pages))
}

/// Parse `/proc/<pid>/io` into `(read_bytes, write_bytes)`.
pub fn parse_proc_io(content: &str) -> Option<(u64, u64)> {
    let mut read_bytes = None;
    let mut write_bytes = None;
    for line in content.lines() {
        if let Some(v) = line.strip_prefix("read_bytes:") {
            read_bytes = v.trim().parse().ok();
        } else if let Some(v) = line.strip_prefix("write_bytes:") {
            write_bytes = v.trim().parse().ok();
        }
    }
    Some((read_bytes?, write_bytes?))
}

/// Parse `/proc/net/dev` (skipping `lo`) into total `(rx_bytes, tx_bytes)`.
pub fn parse_net_dev(content: &str) -> NetTotals {
    let mut totals = NetTotals::default();
    for line in content.lines().skip(2) {
        let Some((iface, rest)) = line.split_once(':') else {
            continue;
        };
        if iface.trim() == "lo" {
            continue;
        }
        let cols: Vec<&str> = rest.split_whitespace().collect();
        if cols.len() >= 9 {
            let rx: u64 = cols[0].parse().unwrap_or(0);
            let tx: u64 = cols[8].parse().unwrap_or(0);
            totals.rx_bytes = totals.rx_bytes.saturating_add(rx);
            totals.tx_bytes = totals.tx_bytes.saturating_add(tx);
        }
    }
    totals
}

fn page_size_bytes() -> u64 {
    let ps = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if ps > 0 { ps as u64 } else { 4096 }
}

fn clk_tck() -> f64 {
    let t = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if t > 0 { t as f64 } else { 100.0 }
}

fn sweep_procs() -> HashMap<u32, ProcRawSample> {
    let mut map = HashMap::new();
    let page_bytes = page_size_bytes();
    let Ok(entries) = fs::read_dir("/proc") else {
        return map;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat_str) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some((name, cpu_ticks, rss_pages)) = parse_proc_stat(&stat_str) else {
            continue;
        };
        // Exclude kernel threads with 0 RSS.
        if rss_pages == 0 {
            continue;
        }
        let rss_mib = round2((rss_pages * page_bytes) as f64 / (1024.0 * 1024.0));
        let io_bytes = fs::read_to_string(format!("/proc/{pid}/io"))
            .ok()
            .and_then(|s| parse_proc_io(&s));
        map.insert(
            pid,
            ProcRawSample {
                pid,
                name,
                rss_mib,
                cpu_ticks,
                io_bytes,
            },
        );
    }
    map
}

fn top_ram_from_procs(procs: &HashMap<u32, ProcRawSample>) -> Vec<TopRamProc> {
    let mut list: Vec<TopRamProc> = procs
        .values()
        .map(|p| TopRamProc {
            pid: p.pid,
            name: p.name.clone(),
            rss_mib: p.rss_mib,
        })
        .collect();
    list.sort_by(|a, b| {
        b.rss_mib
            .partial_cmp(&a.rss_mib)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.pid.cmp(&b.pid))
    });
    list.truncate(5);
    list
}

impl BackgroundSnapshot {
    pub fn capture() -> Self {
        let gpu_processes = query_gpu_processes();
        let procs = sweep_procs();
        let top_ram = top_ram_from_procs(&procs);
        let net = fs::read_to_string("/proc/net/dev")
            .map(|s| parse_net_dev(&s))
            .unwrap_or_default();
        Self {
            gpu_processes,
            top_ram,
            procs,
            net,
        }
    }

    pub fn to_start_json(&self) -> Value {
        json!({
            "gpu_processes": self.gpu_processes,
            "top_ram": self.top_ram,
        })
    }
}

pub fn compute_summary_json(
    start: &BackgroundSnapshot,
    end: &BackgroundSnapshot,
    duration_s: f64,
) -> Value {
    let dur = duration_s.max(0.001);
    let tck = clk_tck();

    let mut top_cpu: Vec<TopCpuProc> = end
        .procs
        .iter()
        .filter_map(|(pid, ep)| {
            let sp = start.procs.get(pid)?;
            let delta_ticks = ep.cpu_ticks.saturating_sub(sp.cpu_ticks);
            if delta_ticks == 0 {
                return None;
            }
            let cpu_pct = round2((delta_ticks as f64 / tck) / dur * 100.0);
            Some(TopCpuProc {
                pid: *pid,
                name: ep.name.clone(),
                cpu_pct,
            })
        })
        .collect();
    top_cpu.sort_by(|a, b| {
        b.cpu_pct
            .partial_cmp(&a.cpu_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.pid.cmp(&b.pid))
    });
    top_cpu.truncate(5);

    let mut top_disk_io: Vec<TopDiskIoProc> = end
        .procs
        .iter()
        .filter_map(|(pid, ep)| {
            let sp = start.procs.get(pid)?;
            let (sr, sw) = sp.io_bytes?;
            let (er, ew) = ep.io_bytes?;
            let dr = er.saturating_sub(sr);
            let dw = ew.saturating_sub(sw);
            if dr == 0 && dw == 0 {
                return None;
            }
            Some(TopDiskIoProc {
                pid: *pid,
                name: ep.name.clone(),
                read_mb: round2(dr as f64 / (1024.0 * 1024.0)),
                write_mb: round2(dw as f64 / (1024.0 * 1024.0)),
            })
        })
        .collect();
    top_disk_io.sort_by(|a, b| {
        (b.read_mb + b.write_mb)
            .partial_cmp(&(a.read_mb + a.write_mb))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.pid.cmp(&b.pid))
    });
    top_disk_io.truncate(5);

    let net_rx_mb = round2(end.net.rx_bytes.saturating_sub(start.net.rx_bytes) as f64 / (1024.0 * 1024.0));
    let net_tx_mb = round2(end.net.tx_bytes.saturating_sub(start.net.tx_bytes) as f64 / (1024.0 * 1024.0));

    json!({
        "gpu_processes": end.gpu_processes,
        "top_ram": end.top_ram,
        "top_cpu_delta": top_cpu,
        "top_disk_io_delta": top_disk_io,
        "net_rx_mb": net_rx_mb,
        "net_tx_mb": net_tx_mb,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_stat_with_spaces_in_comm() {
        // 24 fields total; fields 14(utime)=100, 15(stime)=50, 24(rss)=2560
        let line = "1234 (Web Content) S 1 1 1 0 -1 4194304 0 0 0 0 100 50 0 0 20 0 1 0 12345 104857600 2560 18446744073709551615";
        let (name, ticks, rss) = parse_proc_stat(line).unwrap();
        assert_eq!(name, "Web Content");
        assert_eq!(ticks, 150);
        assert_eq!(rss, 2560);
    }

    #[test]
    fn parses_proc_io() {
        let content = "rchar: 100\nwchar: 200\nread_bytes: 1048576\nwrite_bytes: 2097152\n";
        assert_eq!(parse_proc_io(content), Some((1048576, 2097152)));
    }

    #[test]
    fn parses_net_dev_skipping_lo() {
        let content = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 1000000 10 0 0 0 0 0 0 1000000 10 0 0 0 0 0 0
  eth0: 2097152 20 0 0 0 0 0 0 1048576 15 0 0 0 0 0 0
";
        let net = parse_net_dev(content);
        assert_eq!(net.rx_bytes, 2097152);
        assert_eq!(net.tx_bytes, 1048576);
    }
}
