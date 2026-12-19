//! GPU telemetry via NVML (user-space, no privileges needed).
//! Everything is fail-safe: an unsupported query yields 0 / empty.

use nvml_wrapper::enum_wrappers::device::{
    Clock, PcieUtilCounter, TemperatureSensor, TemperatureThreshold,
};
use nvml_wrapper::Nvml;

/// Named throttle flags for the CSV, semicolon-separated (or "none").
pub fn throttle_names(bits: u64) -> String {
    if bits == 0 {
        return "none".to_string();
    }
    let mut out = Vec::new();
    // NVML clocks-throttle-reason bit values (from nvml.h)
    const FLAGS: &[(u64, &str)] = &[
        (0x1, "gpu_idle"),
        (0x2, "apps_clocks"),
        (0x4, "sw_power_cap"),
        (0x8, "hw_slowdown"),
        (0x10, "hw_thermal"),
        (0x20, "sync_boost"),
        (0x40, "sw_thermal"),
        (0x80, "hw_power_brake"),
        (0x100, "hw_thermal_power_brake"),
        (0x200, "display_clocks"),
        (0x400, "low_utilization"),
    ];
    for &(bit, name) in FLAGS {
        if bits & bit != 0 {
            out.push(name);
        }
    }
    if out.is_empty() {
        format!("other({bits:#x})")
    } else {
        out.join(";")
    }
}

#[derive(Debug, Clone, Default)]
pub struct GpuInfo {
    pub util_percent: u32,
    /// Framebuffer/memory-controller utilization in %.
    pub mem_util_percent: u32,
    pub enc_util_percent: u32,
    pub dec_util_percent: u32,
    pub core_clock_mhz: u32,
    /// SM (shader) clock in MHz.
    pub sm_clock_mhz: u32,
    pub mem_clock_mhz: u32,
    pub vid_clock_mhz: u32,
    pub temp_c: u32,
    pub power_w: f32,
    pub power_limit_w: f32,
    /// Fan speed in % (0 when unsupported).
    pub fan_percent: u32,
    /// Performance state, e.g. "P0".
    pub pstate: String,
    pub vram_used_mb: u32,
    pub vram_free_mb: u32,
    pub vram_total_mb: u32,
    pub bar1_used_mb: u32,
    pub bar1_free_mb: u32,
    /// Per-process VRAM (graphics + compute processes on the GPU).
    pub game_vram_mb: u32,
    pub other_procs_vram_mb: u32,
    pub gpu_proc_count: u32,
    /// PCIe throughput in KiB/s (0 when unsupported).
    pub pcie_rx_kibs: u32,
    pub pcie_tx_kibs: u32,
    /// Current PCIe link generation and width (static; cached after first read).
    pub pcie_link_gen: u32,
    pub pcie_link_width: u32,
    pub pcie_replay_count: u64,
    /// NVML clocks-throttle-reasons bitmask.
    pub throttle_bits: u64,
}

/// Human-readable role of a process holding GPU memory. NVML reports two
/// process lists (graphics + compute) on Linux; merged per PID, a process can
/// appear in both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcKind {
    Graphics,
    Compute,
    Both,
}

impl ProcKind {
    pub fn label(self) -> &'static str {
        match self {
            ProcKind::Graphics => "Graphics",
            ProcKind::Compute => "Compute",
            ProcKind::Both => "Graphics + Compute",
        }
    }
}

/// One process holding GPU memory, for the settings VRAM page.
#[derive(Debug, Clone)]
pub struct VramProcess {
    pub pid: u32,
    pub name: String,
    pub vram_mb: u32,
    pub kind: ProcKind,
}

/// One-page VRAM snapshot: device totals plus per-process usage (sorted desc).
#[derive(Debug, Clone, Default)]
pub struct VramPage {
    pub used_mb: u32,
    pub free_mb: u32,
    pub total_mb: u32,
    pub procs: Vec<VramProcess>,
}

/// Process display name from /proc; NVML only reports PIDs.
fn proc_name(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .map(|s| {
            let s = s.trim().to_string();
            if s.is_empty() {
                format!("pid {pid}")
            } else {
                s
            }
        })
        .unwrap_or_else(|_| format!("pid {pid}"))
}

fn used_mb(v: nvml_wrapper::enums::device::UsedGpuMemory) -> u32 {
    match v {
        nvml_wrapper::enums::device::UsedGpuMemory::Used(b) => (b / (1024 * 1024)) as u32,
        nvml_wrapper::enums::device::UsedGpuMemory::Unavailable => 0,
    }
}

/// Low-overhead VRAM page read for the settings UI: device totals plus the
/// running graphics + compute process lists, deduplicated by PID.
pub fn read_vram_page() -> Option<VramPage> {
    let nvml = Nvml::init().ok()?;
    let dev = nvml.device_by_index(0).ok()?;
    let mem = dev.memory_info().ok()?;

    // (vram_mb, graphics, compute) per PID.
    let mut by_pid: std::collections::HashMap<u32, (u32, bool, bool)> =
        std::collections::HashMap::new();
    for p in dev.running_graphics_processes().unwrap_or_default() {
        let mb = used_mb(p.used_gpu_memory);
        by_pid
            .entry(p.pid)
            .and_modify(|e| {
                e.1 = true;
                e.0 = e.0.max(mb);
            })
            .or_insert((mb, true, false));
    }
    for p in dev.running_compute_processes().unwrap_or_default() {
        let mb = used_mb(p.used_gpu_memory);
        by_pid
            .entry(p.pid)
            .and_modify(|e| {
                e.2 = true;
                e.0 = e.0.max(mb);
            })
            .or_insert((mb, false, true));
    }

    let mut procs: Vec<VramProcess> = by_pid
        .into_iter()
        .map(|(pid, (mb, g, c))| VramProcess {
            name: proc_name(pid),
            pid,
            vram_mb: mb,
            kind: match (g, c) {
                (true, false) => ProcKind::Graphics,
                (false, true) => ProcKind::Compute,
                _ => ProcKind::Both,
            },
        })
        .collect();
    procs.sort_by(|a, b| b.vram_mb.cmp(&a.vram_mb).then(a.pid.cmp(&b.pid)));

    Some(VramPage {
        used_mb: (mem.used / (1024 * 1024)) as u32,
        free_mb: (mem.free / (1024 * 1024)) as u32,
        total_mb: (mem.total / (1024 * 1024)) as u32,
        procs,
    })
}

pub struct GpuReader {
    nvml: Option<Nvml>,
    /// PCIe link gen/width never change while the driver is up; read once.
    link_static: Option<(u32, u32)>,
}

impl GpuReader {
    pub fn new() -> Self {
        GpuReader {
            nvml: Nvml::init().ok(),
            link_static: None,
        }
    }

    /// `game_pid`: the presenting game process (0 = unknown), for per-proc VRAM.
    pub fn read(&mut self, game_pid: u32) -> Option<GpuInfo> {
        let nvml = self.nvml.as_mut()?;
        let dev = nvml.device_by_index(0).ok()?;
        let mem = dev.memory_info().ok();
        let bar1 = dev.bar1_memory_info().ok();
        let util = dev.utilization_rates().ok();

        let mut info = GpuInfo {
            util_percent: util.as_ref().map(|u| u.gpu).unwrap_or(0),
            mem_util_percent: util.as_ref().map(|u| u.memory).unwrap_or(0),
            enc_util_percent: dev.encoder_utilization().map(|u| u.utilization).unwrap_or(0),
            dec_util_percent: dev.decoder_utilization().map(|u| u.utilization).unwrap_or(0),
            core_clock_mhz: dev.clock_info(Clock::Graphics).unwrap_or(0),
            sm_clock_mhz: dev.clock_info(Clock::SM).unwrap_or(0),
            mem_clock_mhz: dev.clock_info(Clock::Memory).unwrap_or(0),
            vid_clock_mhz: dev.clock_info(Clock::Video).unwrap_or(0),
            temp_c: dev.temperature(TemperatureSensor::Gpu).unwrap_or(0),
            power_w: dev.power_usage().map(|mw| mw as f32 / 1000.0).unwrap_or(0.0),
            power_limit_w: dev.power_management_limit().map(|mw| mw as f32 / 1000.0).unwrap_or(0.0),
            fan_percent: dev.fan_speed(0).unwrap_or(0),
            pstate: dev
                .performance_state()
                .map(|p| format!("{p:?}"))
                .unwrap_or_default(),
            vram_used_mb: mem
                .as_ref()
                .map(|m| (m.used / (1024 * 1024)) as u32)
                .unwrap_or(0),
            vram_free_mb: mem
                .as_ref()
                .map(|m| (m.free / (1024 * 1024)) as u32)
                .unwrap_or(0),
            vram_total_mb: mem
                .as_ref()
                .map(|m| (m.total / (1024 * 1024)) as u32)
                .unwrap_or(0),
            bar1_used_mb: bar1
                .as_ref()
                .map(|b| (b.used / (1024 * 1024)) as u32)
                .unwrap_or(0),
            bar1_free_mb: bar1
                .as_ref()
                .map(|b| (b.free / (1024 * 1024)) as u32)
                .unwrap_or(0),
            pcie_rx_kibs: dev.pcie_throughput(PcieUtilCounter::Receive).unwrap_or(0),
            pcie_tx_kibs: dev.pcie_throughput(PcieUtilCounter::Send).unwrap_or(0),
            pcie_link_gen: 0,
            pcie_link_width: 0,
            pcie_replay_count: dev.pcie_replay_counter().unwrap_or(0) as u64,
            throttle_bits: dev.current_throttle_reasons().map(|r| r.bits()).unwrap_or(0),
            ..Default::default()
        };

        // Per-process VRAM: graphics + compute process lists (deduplicated by PID
        // since NVML reports C+G processes in both lists on Linux).
        let mut by_pid: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        for p in dev
            .running_graphics_processes()
            .unwrap_or_default()
            .into_iter()
            .chain(dev.running_compute_processes().unwrap_or_default())
        {
            let mb = match p.used_gpu_memory {
                nvml_wrapper::enums::device::UsedGpuMemory::Used(b) => (b / (1024 * 1024)) as u32,
                nvml_wrapper::enums::device::UsedGpuMemory::Unavailable => 0,
            };
            by_pid.entry(p.pid).and_modify(|e| *e = (*e).max(mb)).or_insert(mb);
        }
        info.gpu_proc_count = by_pid.len() as u32;
        for (pid, mb) in by_pid {
            if game_pid != 0 && pid == game_pid {
                info.game_vram_mb += mb;
            } else {
                info.other_procs_vram_mb += mb;
            }
        }

        // Static link info, cached after the first successful read.
        let (gen, width) = match &self.link_static {
            Some(gw) => *gw,
            None => {
                let gw = (
                    dev.current_pcie_link_gen().unwrap_or(0),
                    dev.current_pcie_link_width().unwrap_or(0),
                );
                if gw.0 != 0 || gw.1 != 0 {
                    self.link_static = Some(gw);
                }
                gw
            }
        };
        info.pcie_link_gen = gen;
        info.pcie_link_width = width;
        Some(info)
    }
}

/// One-shot static GPU facts for the session metadata.
#[derive(Debug, Clone, Default)]
pub struct GpuStaticInfo {
    pub name: String,
    pub driver_version: String,
    pub vbios_version: String,
    pub vram_total_mb: u32,
    pub bar1_total_mb: u32,
    pub pcie_max_gen: u32,
    pub pcie_max_width: u32,
    pub thermal_slowdown_c: u32,
    pub thermal_shutdown_c: u32,
    pub power_limit_default_w: f32,
    pub power_limit_w: f32,
}

pub fn read_gpu_static() -> Option<GpuStaticInfo> {
    let nvml = Nvml::init().ok()?;
    let dev = nvml.device_by_index(0).ok()?;
    let mem = dev.memory_info().ok();
    let bar1 = dev.bar1_memory_info().ok();
    Some(GpuStaticInfo {
        name: dev.name().unwrap_or_default(),
        driver_version: nvml.sys_driver_version().unwrap_or_default(),
        vbios_version: dev.vbios_version().unwrap_or_default(),
        vram_total_mb: mem.map(|m| (m.total / (1024 * 1024)) as u32).unwrap_or(0),
        bar1_total_mb: bar1.map(|b| (b.total / (1024 * 1024)) as u32).unwrap_or(0),
        pcie_max_gen: dev.max_pcie_link_gen().unwrap_or(0),
        pcie_max_width: dev.max_pcie_link_width().unwrap_or(0),
        thermal_slowdown_c: dev
            .temperature_threshold(TemperatureThreshold::Slowdown)
            .unwrap_or(0),
        thermal_shutdown_c: dev
            .temperature_threshold(TemperatureThreshold::Shutdown)
            .unwrap_or(0),
        power_limit_default_w: dev
            .power_management_limit_default()
            .map(|mw| mw as f32 / 1000.0)
            .unwrap_or(0.0),
        power_limit_w: dev.power_management_limit().map(|mw| mw as f32 / 1000.0).unwrap_or(0.0),
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vram_page_sorts_desc_and_reads_totals() {
        if let Some(p) = read_vram_page() {
            assert!(p.total_mb > 0);
            for w in p.procs.windows(2) {
                assert!(w[0].vram_mb >= w[1].vram_mb, "procs not sorted desc");
            }
            for pr in &p.procs {
                assert!(!pr.name.is_empty());
            }
        }
    }
}
