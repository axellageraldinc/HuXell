//! CPU telemetry: /proc/stat utilization breakdown, per-core utilization and
//! clocks, k10temp, RAPL power, context switches / interrupts, loadavg.

use std::fs;
use std::time::Instant;

#[derive(Debug, Clone, Default)]
pub struct CpuInfo {
    /// Aggregate busy % (idle + iowait excluded).
    pub util_percent: f32,
    pub user_pct: f32,
    pub sys_pct: f32,
    pub iowait_pct: f32,
    pub irq_pct: f32,
    pub softirq_pct: f32,
    /// Busiest single core, in % (per-core /proc/stat deltas).
    pub peak_core_pct: f32,
    pub peak_core_id: usize,
    /// 2nd / 3rd busiest cores, in %.
    pub top2_core_pct: f32,
    pub top3_core_pct: f32,
    pub clock_avg_mhz: u32,
    pub clock_max_mhz: u32,
    pub clock_min_mhz: u32,
    pub temp_c: f32,
    pub power_w: f32,
    /// System-wide context switches and interrupts per second.
    pub ctxt_per_s: f64,
    pub intr_per_s: f64,
    pub procs_running: u64,
    pub procs_blocked: u64,
    pub loadavg_1m: f64,
}

struct StatTimes {
    /// Aggregate `cpu ` line: user nice system idle iowait irq softirq steal guest guest_nice.
    agg: Vec<u64>,
    /// Per-core `(idx, times)` for every `cpuN` line.
    cores: Vec<(usize, Vec<u64>)>,
    ctxt: u64,
    intr: u64,
    procs_running: u64,
    procs_blocked: u64,
}

fn read_stat() -> std::io::Result<StatTimes> {
    let s = fs::read_to_string("/proc/stat")?;
    let mut st = StatTimes {
        agg: Vec::new(),
        cores: Vec::new(),
        ctxt: 0,
        intr: 0,
        procs_running: 0,
        procs_blocked: 0,
    };
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("cpu") {
            if let Some(nums) = rest.strip_prefix(' ') {
                let vals: Vec<u64> = nums.split_whitespace().filter_map(|v| v.parse().ok()).collect();
                if !vals.is_empty() {
                    st.agg = vals;
                }
            } else if let Some(sp) = rest.find(' ') {
                let (idpart, nums) = (&rest[..sp], &rest[sp..]);
                if !idpart.is_empty() && idpart.chars().all(|c| c.is_ascii_digit()) {
                    let idx: usize = idpart.parse().unwrap_or(usize::MAX);
                    let vals: Vec<u64> =
                        nums.split_whitespace().filter_map(|v| v.parse().ok()).collect();
                    if !vals.is_empty() {
                        st.cores.push((idx, vals));
                    }
                }
            }
        } else if let Some(v) = line.strip_prefix("ctxt ") {
            st.ctxt = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("intr ") {
            st.intr = v.split_whitespace().next().and_then(|f| f.parse().ok()).unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("procs_running ") {
            st.procs_running = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("procs_blocked ") {
            st.procs_blocked = v.trim().parse().unwrap_or(0);
        }
    }
    if st.agg.is_empty() {
        return Err(std::io::Error::other("no aggregate cpu line"));
    }
    Ok(st)
}

fn read_loadavg() -> f64 {
    fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
        .unwrap_or(0.0)
}

fn read_rapl_energy() -> std::io::Result<u64> {
    // Prefer rapl:0 (package), fall back to the first readable rapl:*
    for entry in fs::read_dir("/sys/class/powercap")? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("intel-rapl:") && !name.starts_with("amd_energy") {
            continue;
        }
        if let Ok(txt) = fs::read_to_string(entry.path().join("energy_uj")) {
            return txt.trim().parse().map_err(std::io::Error::other);
        }
    }
    // Fallback: hwmon power1_average / power1_input (name contains "power")
    if let Ok(entries) = fs::read_dir("/sys/class/hwmon") {
        for entry in entries.flatten() {
            let name = fs::read_to_string(entry.path().join("name"))
                .unwrap_or_default();
            if name.trim().contains("power") {
                if let Ok(t) = fs::read_to_string(entry.path().join("power1_average")) {
                    if let Ok(uw) = t.trim().parse::<f64>() {
                        return Ok((uw / 1_000_000.0) as u64);
                    }
                }
            }
        }
    }
    Err(std::io::Error::other("no package energy counter"))
}

pub struct CpuReader {
    prev: Option<StatTimes>,
    prev_energy_uj: Option<(u64, Instant)>,
    prev_t: Option<Instant>,
}

impl CpuReader {
    pub fn new() -> Self {
        CpuReader {
            prev: None,
            prev_energy_uj: None,
            prev_t: None,
        }
    }

    /// Delta-based sampling; call at a steady interval (>=100ms) for meaningful values.
    pub fn read(&mut self) -> std::io::Result<CpuInfo> {
        let mut info = CpuInfo::default();
        let now = Instant::now();
        let cur = read_stat()?;

        if let Some(prev) = &self.prev {
            let dt = self.prev_t.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.5);
            let breakdown = |a: &[u64], b: &[u64]| -> Vec<f32> {
                let d: Vec<i64> = a.iter().zip(b.iter()).map(|(x, y)| *x as i64 - *y as i64).collect();
                let total: i64 = d.iter().sum::<i64>().max(1);
                let pct = |i: usize| (d.get(i).copied().unwrap_or(0).max(0) as f32 / total as f32 * 100.0).clamp(0.0, 100.0);
                // 0=user 1=nice 2=system 3=idle 4=iowait 5=irq 6=softirq 7=steal
                let mut v = vec![
                    pct(0) + pct(1),
                    pct(2),
                    pct(4),
                    pct(5),
                    pct(6),
                ];
                v.push((pct(0) + pct(1) + pct(2) + pct(5) + pct(6)).min(100.0)); // util
                v
            };
            let b = breakdown(&cur.agg, &prev.agg);
            info.user_pct = b[0];
            info.sys_pct = b[1];
            info.iowait_pct = b[2];
            info.irq_pct = b[3];
            info.softirq_pct = b[4];
            info.util_percent = b[5];

            if dt > 0.0 {
                info.ctxt_per_s = cur.ctxt.saturating_sub(prev.ctxt) as f64 / dt;
                info.intr_per_s = cur.intr.saturating_sub(prev.intr) as f64 / dt;
            }
        }
        info.procs_running = cur.procs_running;
        info.procs_blocked = cur.procs_blocked;
        info.loadavg_1m = read_loadavg();

        // Per-core utilization: keep top 3
        let mut cores: Vec<(usize, f32)> = Vec::with_capacity(cur.cores.len());
        for (idx, ct) in &cur.cores {
            if let Some((_, pt)) = self.prev.as_ref().and_then(|p| p.cores.iter().find(|(i, _)| i == idx)) {
                let d: Vec<i64> = ct.iter().zip(pt.iter()).map(|(a, b)| *a as i64 - *b as i64).collect();
                let total: i64 = d.iter().sum();
                if total > 0 {
                    let idle = d.get(3).copied().unwrap_or(0).max(0);
                    let iowait = d.get(4).copied().unwrap_or(0).max(0);
                    let busy = total - idle - iowait;
                    cores.push((*idx, (busy as f32 / total as f32 * 100.0).clamp(0.0, 100.0)));
                }
            }
        }
        cores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        if let Some(&(id, pct)) = cores.first() {
            info.peak_core_pct = pct;
            info.peak_core_id = id;
        }
        if let Some(&(_, pct)) = cores.get(1) {
            info.top2_core_pct = pct;
        }
        if let Some(&(_, pct)) = cores.get(2) {
            info.top3_core_pct = pct;
        }

        // Per-core clocks (avg/max/min)
        let mut freqs = Vec::new();
        if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if !name.starts_with("cpu") || !name[3..].chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                if let Ok(f) = fs::read_to_string(entry.path().join("cpufreq/scaling_cur_freq")) {
                    if let Ok(khz) = f.trim().parse::<u64>() {
                        freqs.push(khz / 1000);
                    }
                }
            }
        }
        if !freqs.is_empty() {
            let sum: u64 = freqs.iter().sum();
            info.clock_avg_mhz = (sum / freqs.len() as u64) as u32;
            info.clock_max_mhz = *freqs.iter().max().unwrap() as u32;
            info.clock_min_mhz = *freqs.iter().min().unwrap() as u32;
        }

        // Temperature: prefer k10temp
        if let Ok(entries) = fs::read_dir("/sys/class/hwmon") {
            for entry in entries.flatten() {
                let name = fs::read_to_string(entry.path().join("name")).unwrap_or_default();
                if name.trim() == "k10temp" {
                    if let Ok(t) = fs::read_to_string(entry.path().join("temp1_input")) {
                        if let Ok(milli) = t.trim().parse::<f32>() {
                            info.temp_c = milli / 1000.0;
                        }
                    }
                    break;
                }
            }
        }

        // Package power from the energy counter (handles wraparound)
        if let Ok(e) = read_rapl_energy() {
            if let Some((prev_e, prev_t)) = self.prev_energy_uj {
                let dt = now.duration_since(prev_t).as_secs_f64();
                if dt > 0.0 {
                    let max_uj: f64 = fs::read_to_string(
                        "/sys/class/powercap/intel-rapl:0/max_energy_range_uj",
                    )
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(2_621_440_000_000.0);
                    let mut d = e as f64 - prev_e as f64;
                    if d < 0.0 {
                        d += max_uj; // wrapped
                    }
                    info.power_w = (d / dt / 1_000_000.0) as f32;
                }
            }
            self.prev_energy_uj = Some((e, now));
        }

        self.prev = Some(cur);
        self.prev_t = Some(now);
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_takes_two_samples() {
        let mut r = CpuReader::new();
        let first = r.read().unwrap();
        assert_eq!(first.util_percent, 0.0); // no delta on first sample
        std::thread::sleep(std::time::Duration::from_millis(120));
        let second = r.read().unwrap();
        assert!(second.loadavg_1m >= 0.0);
    }
}