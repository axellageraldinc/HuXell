//! System-wide extras on the poll tick: Linux PSI pressure stalls, network
//! throughput, and per-process stats for the game PID.

use std::fs;
use std::time::Instant;

#[derive(Debug, Clone, Default)]
pub struct SysInfo {
    /// PSI: % of the tick stalled (some/full), per resource.
    pub psi_cpu_some_pct: f32,
    pub psi_mem_some_pct: f32,
    pub psi_mem_full_pct: f32,
    pub psi_io_some_pct: f32,
    pub psi_io_full_pct: f32,
    /// Aggregate non-loopback network, KiB/s and per-second drops/errs.
    pub net_rx_kbs: f32,
    pub net_tx_kbs: f32,
    pub net_rx_drops_s: f32,
    pub net_tx_drops_s: f32,
    pub net_rx_errs_s: f32,
    pub net_tx_errs_s: f32,
}

#[derive(Clone, Copy, Default)]
struct PsiSample {
    some_us: u64,
    full_us: u64,
}

struct NetSample {
    rx_bytes: u64,
    tx_bytes: u64,
    rx_drops: u64,
    tx_drops: u64,
    rx_errs: u64,
    tx_errs: u64,
}

fn read_psi(resource: &str) -> std::io::Result<PsiSample> {
    let s = fs::read_to_string(format!("/proc/pressure/{resource}"))?;
    let mut some = PsiSample { some_us: 0, full_us: 0 };
    for line in s.lines() {
        let total = line
            .split("total=")
            .nth(1)
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok());
        if let Some(t) = total {
            if line.starts_with("some") {
                some.some_us = t;
            } else if line.starts_with("full") {
                some.full_us = t;
            }
        }
    }
    Ok(some)
}

fn read_net() -> NetSample {
    let mut out = NetSample { rx_bytes: 0, tx_bytes: 0, rx_drops: 0, tx_drops: 0, rx_errs: 0, tx_errs: 0 };
    if let Ok(s) = fs::read_to_string("/proc/net/dev") {
        for line in s.lines().skip(2) {
            let Some((iface, rest)) = line.split_once(':') else { continue };
            if iface.trim() == "lo" {
                continue;
            }
            let f: Vec<&str> = rest.split_whitespace().collect();
            if f.len() < 16 {
                continue;
            }
            let n = |i: usize| f[i].parse::<u64>().unwrap_or(0);
            // iface fields: 0=rx_bytes 2=rx_errs 3=rx_drops 8=tx_bytes 10=tx_errs 11=tx_drops
            out.rx_bytes += n(0);
            out.rx_errs += n(2);
            out.rx_drops += n(3);
            out.tx_bytes += n(8);
            out.tx_errs += n(10);
            out.tx_drops += n(11);
        }
    }
    out
}

pub struct SysReader {
    prev_psi: Option<[PsiSample; 3]>, // cpu, memory, io
    prev_net: Option<NetSample>,
    prev_t: Option<Instant>,
}

impl SysReader {
    pub fn new() -> Self {
        SysReader {
            prev_psi: None,
            prev_net: None,
            prev_t: None,
        }
    }

    /// Delta-based sampling; call at a steady interval (the poll tick).
    pub fn read(&mut self) -> SysInfo {
        let mut info = SysInfo::default();
        let now = Instant::now();
        let dt = self.prev_t.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.5);

        let cur_psi = [
            read_psi("cpu").unwrap_or_default(),
            read_psi("memory").unwrap_or_default(),
            read_psi("io").unwrap_or_default(),
        ];
        let pct = |d: u64| (d as f64 / (dt * 1_000_000.0) * 100.0).clamp(0.0, 100.0) as f32;
        if let Some(prev) = &self.prev_psi {
            info.psi_cpu_some_pct = pct(cur_psi[0].some_us.saturating_sub(prev[0].some_us));
            info.psi_mem_some_pct = pct(cur_psi[1].some_us.saturating_sub(prev[1].some_us));
            info.psi_mem_full_pct = pct(cur_psi[1].full_us.saturating_sub(prev[1].full_us));
            info.psi_io_some_pct = pct(cur_psi[2].some_us.saturating_sub(prev[2].some_us));
            info.psi_io_full_pct = pct(cur_psi[2].full_us.saturating_sub(prev[2].full_us));
        }
        self.prev_psi = Some(cur_psi);

        let net = read_net();
        if let Some(prev) = &self.prev_net {
            if dt > 0.0 {
                info.net_rx_kbs = (net.rx_bytes.saturating_sub(prev.rx_bytes) / 1024) as f32 / dt as f32;
                info.net_tx_kbs = (net.tx_bytes.saturating_sub(prev.tx_bytes) / 1024) as f32 / dt as f32;
                info.net_rx_drops_s = net.rx_drops.saturating_sub(prev.rx_drops) as f32 / dt as f32;
                info.net_tx_drops_s = net.tx_drops.saturating_sub(prev.tx_drops) as f32 / dt as f32;
                info.net_rx_errs_s = net.rx_errs.saturating_sub(prev.rx_errs) as f32 / dt as f32;
                info.net_tx_errs_s = net.tx_errs.saturating_sub(prev.tx_errs) as f32 / dt as f32;
            }
        }
        self.prev_net = Some(net);
        self.prev_t = Some(now);
        info
    }
}

// ---------------------------------------------------------------------------
// Game process stats (/proc/<pid>)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct GameProcInfo {
    pub rss_mib: f32,
    pub threads: u64,
    pub majflt_s: f64,
    pub minflt_s: f64,
    pub vol_ctxt_s: f64,
    pub nonvol_ctxt_s: f64,
    pub io_read_kbs: f32,
    pub io_write_kbs: f32,
    pub io_rchar_kbs: f32,
    pub io_wchar_kbs: f32,
}

#[derive(Clone, Copy, Default)]
struct ProcSample {
    minflt: u64,
    majflt: u64,
    vol_ctxt: u64,
    nonvol_ctxt: u64,
    rchar: u64,
    wchar: u64,
    read_bytes: u64,
    write_bytes: u64,
}

fn read_proc_stat_fields(pid: u32) -> Option<(u64, u64, u64)> {
    // Returns (minflt, majflt, rss_pages) from /proc/<pid>/stat.
    let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = &s[s.rfind(')')? + 1..];
    let f: Vec<&str> = after_comm.split_whitespace().collect();
    // After the comm field: state(0) ... minflt(7) ... majflt(9) ... rss(21).
    Some((
        f.get(7)?.parse().unwrap_or(0),
        f.get(9)?.parse().unwrap_or(0),
        f.get(21)?.parse().unwrap_or(0),
    ))
}

fn read_proc_status(pid: u32) -> Option<(u64, u64, u64)> {
    // Returns (threads, voluntary_ctxt, nonvoluntary_ctxt).
    let s = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let mut threads = 0u64;
    let mut vol = 0u64;
    let mut nonvol = 0u64;
    for line in s.lines() {
        if let Some(v) = line.strip_prefix("Threads:") {
            threads = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("voluntary_ctxt_switches:") {
            vol = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("nonvoluntary_ctxt_switches:") {
            nonvol = v.trim().parse().unwrap_or(0);
        }
    }
    Some((threads, vol, nonvol))
}

fn read_proc_io(pid: u32) -> Option<ProcSample> {
    let s = fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
    let g = |key: &str| -> u64 {
        s.lines()
            .find_map(|l| l.strip_prefix(key).and_then(|v| v.trim().parse().ok()))
            .unwrap_or(0)
    };
    Some(ProcSample {
        minflt: 0,
        majflt: 0,
        vol_ctxt: 0,
        nonvol_ctxt: 0,
        rchar: g("rchar:"),
        wchar: g("wchar:"),
        read_bytes: g("read_bytes:"),
        write_bytes: g("write_bytes:"),
    })
}

pub struct GameProcReader {
    pid: u32,
    prev: Option<ProcSample>,
    prev_t: Option<Instant>,
}

impl GameProcReader {
    pub fn new() -> Self {
        GameProcReader { pid: 0, prev: None, prev_t: None }
    }

    /// Reads stats for `pid`; resets history when the pid changes.
    /// Returns None when pid is 0 (no game) or unreadable.
    pub fn read(&mut self, pid: u32) -> Option<GameProcInfo> {
        if pid == 0 {
            self.pid = 0;
            self.prev = None;
            self.prev_t = None;
            return None;
        }
        if pid != self.pid {
            self.pid = pid;
            self.prev = None;
            self.prev_t = None;
        }
        let now = Instant::now();
        let (minflt, majflt, rss_pages) = read_proc_stat_fields(pid)?;
        let (threads, vol, nonvol) = read_proc_status(pid).unwrap_or((0, 0, 0));
        let io = read_proc_io(pid).unwrap_or_default();
        let rss_mib = rss_pages * 4096u64 / (1024 * 1024) as u64;

        let mut info = GameProcInfo {
            rss_mib: rss_mib as f32,
            threads,
            ..Default::default()
        };
        if let Some(prev) = &self.prev {
            if let Some(pt) = self.prev_t {
                let dt = now.duration_since(pt).as_secs_f64();
                if dt > 0.0 {
                    info.majflt_s = majflt.saturating_sub(prev.majflt) as f64 / dt;
                    info.minflt_s = minflt.saturating_sub(prev.minflt) as f64 / dt;
                    info.vol_ctxt_s = vol.saturating_sub(prev.vol_ctxt) as f64 / dt;
                    info.nonvol_ctxt_s = nonvol.saturating_sub(prev.nonvol_ctxt) as f64 / dt;
                    info.io_read_kbs = (io.read_bytes.saturating_sub(prev.read_bytes) / 1024) as f32 / dt as f32;
                    info.io_write_kbs = (io.write_bytes.saturating_sub(prev.write_bytes) / 1024) as f32 / dt as f32;
                    info.io_rchar_kbs = (io.rchar.saturating_sub(prev.rchar) / 1024) as f32 / dt as f32;
                    info.io_wchar_kbs = (io.wchar.saturating_sub(prev.wchar) / 1024) as f32 / dt as f32;
                }
            }
        }
        self.prev = Some(ProcSample {
            minflt,
            majflt,
            vol_ctxt: vol,
            nonvol_ctxt: nonvol,
            rchar: io.rchar,
            wchar: io.wchar,
            read_bytes: io.read_bytes,
            write_bytes: io.write_bytes,
        });
        self.prev_t = Some(now);
        Some(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sys_reader_reads() {
        let mut r = SysReader::new();
        let _ = r.read();
        let info = r.read();
        assert!(info.psi_cpu_some_pct >= 0.0);
    }

    #[test]
    fn game_proc_reader_zero_pid_is_none() {
        let mut r = GameProcReader::new();
        assert!(r.read(0).is_none());
        assert!(r.read(std::process::id()).is_some());
    }
}