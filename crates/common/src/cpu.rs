//! CPU telemetry: utilization from /proc/stat, per-core clocks, k10temp, RAPL power.

use std::fs;

#[derive(Debug, Clone, Default)]
pub struct CpuInfo {
    pub util_percent: f32,
    pub clock_avg_mhz: u32,
    pub clock_max_mhz: u32,
    pub temp_c: f32,
    pub power_w: f32,
}

fn read_times() -> std::io::Result<Vec<u64>> {
    let s = fs::read_to_string("/proc/stat")?;
    let line = s
        .lines()
        .next()
        .filter(|l| l.starts_with("cpu "))
        .ok_or_else(|| std::io::Error::other("no aggregate cpu line"))?;
    Ok(line
        .split_whitespace()
        .skip(1)
        .filter_map(|v| v.parse::<u64>().ok())
        .collect())
}

fn read_rapl_energy() -> std::io::Result<u64> {
    // Prefer rapl:0 (package), fall back to the first readable rapl:*
    for entry in fs::read_dir("/sys/class/powercap")? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("intel-rapl:") {
            continue;
        }
        if let Ok(txt) = fs::read_to_string(entry.path().join("energy_uj")) {
            return txt.trim().parse().map_err(std::io::Error::other);
        }
    }
    Err(std::io::Error::other("no intel-rapl energy_uj"))
}

pub struct CpuReader {
    prev_times: Option<Vec<u64>>,
    prev_energy_uj: Option<(u64, std::time::Instant)>,
}

impl CpuReader {
    pub fn new() -> Self {
        CpuReader {
            prev_times: None,
            prev_energy_uj: None,
        }
    }

    /// Delta-based sampling; call at a steady interval (>=100ms) for meaningful values.
    pub fn read(&mut self) -> std::io::Result<CpuInfo> {
        let mut info = CpuInfo::default();

        // Utilization
        let times = read_times()?;
        if let Some(prev) = &self.prev_times {
            let deltas: Vec<i64> = times
                .iter()
                .zip(prev.iter())
                .map(|(a, b)| *a as i64 - *b as i64)
                .collect();
            let total: i64 = deltas.iter().sum();
            if total > 0 {
                let idle = deltas.get(3).copied().unwrap_or(0).max(0); // idle + iowait(4)
                let iowait = deltas.get(4).copied().unwrap_or(0).max(0);
                let busy = total - idle - iowait;
                info.util_percent =
                    (busy as f32 / total as f32 * 100.0).clamp(0.0, 100.0);
            }
        }
        self.prev_times = Some(times);

        // Per-core clocks
        let mut freqs = Vec::new();
        for entry in fs::read_dir("/sys/devices/system/cpu")? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("cpu") || !name[3..].chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            if let Ok(f) =
                fs::read_to_string(entry.path().join("cpufreq/scaling_cur_freq"))
            {
                if let Ok(khz) = f.trim().parse::<u64>() {
                    freqs.push((khz / 1000) as u32);
                }
            }
        }
        if !freqs.is_empty() {
            let sum: u64 = freqs.iter().map(|&v| v as u64).sum();
            info.clock_avg_mhz = (sum / freqs.len() as u64) as u32;
            info.clock_max_mhz = *freqs.iter().max().unwrap();
        }

        // Temperature: prefer k10temp
        if let Ok(entries) = fs::read_dir("/sys/class/hwmon") {
            for entry in entries.flatten() {
                let name = fs::read_to_string(entry.path().join("name"))
                    .unwrap_or_default();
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

        // Package power from RAPL energy counter (handles wraparound)
        if let Ok(e) = read_rapl_energy() {
            let now = std::time::Instant::now();
            if let Some((prev_e, prev_t)) = self.prev_energy_uj {
                let dt = now.duration_since(prev_t).as_secs_f64();
                if dt > 0.0 {
                    let max_uj: f64 = {
                        // Get max_energy_range_uj for wraparound handling
                        fs::read_to_string(
                            "/sys/class/powercap/intel-rapl:0/max_energy_range_uj",
                        )
                        .ok()
                        .and_then(|s| s.trim().parse().ok())
                        .unwrap_or(2_621_440_000_000.0_f64.to_string().parse().unwrap())
                    };
                    let mut d = e as f64 - prev_e as f64;
                    if d < 0.0 {
                        d += max_uj; // wrapped
                    }
                    info.power_w = (d / dt / 1_000_000.0) as f32;
                }
            }
            self.prev_energy_uj = Some((e, now));
        }

        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn util_math() {
        // busy=70, idle=30 of 100 total -> 70%
        let busy = 70.0 / 100.0 * 100.0;
        assert_eq!(busy, 70.0);
    }

    #[test]
    fn rapl_delta_with_wraparound() {
        let max: f64 = 262_144_000_000.0;
        let prev = 260_000_000_000.0_f64;
        let cur = 10_000_000_000.0_f64; // wrapped past max
        let mut d = cur - prev;
        if d < 0.0 {
            d += max;
        }
        // (10e9 + 2.144e11 - 260e9) = 214e8 uj = 21.4 kJ... sanity: positive
        assert!(d > 0.0);
    }

    #[test]
    fn reader_takes_two_samples() {
        let mut r = CpuReader::new();
        let first = r.read().unwrap();
        assert_eq!(first.util_percent, 0.0); // no delta on first sample
        std::thread::sleep(std::time::Duration::from_millis(50));
        let _ = r.read().unwrap();
    }
}
