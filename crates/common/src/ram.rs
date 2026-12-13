//! RAM usage from /proc/meminfo.

use std::fs;

#[derive(Debug, Clone, Default)]
pub struct RamInfo {
    pub used_gib: f32,
    pub total_gib: f32,
    pub percent: f32,
}

pub fn read() -> std::io::Result<RamInfo> {
    let s = fs::read_to_string("/proc/meminfo")?;
    let get = |key: &str| -> Option<f64> {
        s.lines().find_map(|l| {
            let rest = l.strip_prefix(key)?;
            rest.trim_end_matches("kB").trim().parse::<f64>().ok()
        })
    };
    let total = get("MemTotal:").ok_or_else(|| std::io::Error::other("no MemTotal"))?;
    let avail = get("MemAvailable:").unwrap_or(total);
    let used_kib = (total - avail).max(0.0);
    Ok(RamInfo {
        used_gib: (used_kib / 1024.0 / 1024.0) as f32,
        total_gib: (total / 1024.0 / 1024.0) as f32,
        percent: (used_kib / total * 100.0) as f32,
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
}
