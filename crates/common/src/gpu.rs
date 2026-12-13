//! GPU telemetry via NVML (user-space, no privileges needed).

use nvml_wrapper::Nvml;

#[derive(Debug, Clone, Default)]
pub struct GpuInfo {
    pub util_percent: u32,
    pub core_clock_mhz: u32,
    pub mem_clock_mhz: u32,
    pub temp_c: u32,
    pub power_w: f32,
    pub vram_used_mb: u32,
    pub vram_total_mb: u32,
}

pub struct GpuReader {
    nvml: Option<Nvml>,
}

impl GpuReader {
    pub fn new() -> Self {
        GpuReader {
            nvml: Nvml::init().ok(),
        }
    }

    pub fn read(&mut self) -> Option<GpuInfo> {
        let nvml = self.nvml.as_mut()?;
        let dev = nvml.device_by_index(0).ok()?;
        let mem = dev.memory_info().ok();
        Some(GpuInfo {
            util_percent: dev.utilization_rates().map(|u| u.gpu).unwrap_or(0),
            core_clock_mhz: dev
                .clock_info(nvml_wrapper::enum_wrappers::device::Clock::Graphics)
                .unwrap_or(0),
            mem_clock_mhz: dev
                .clock_info(nvml_wrapper::enum_wrappers::device::Clock::Memory)
                .unwrap_or(0),
            temp_c: dev
                .temperature(nvml_wrapper::enum_wrappers::device::TemperatureSensor::Gpu)
                .unwrap_or(0),
            power_w: dev.power_usage().map(|mw| mw as f32 / 1000.0).unwrap_or(0.0),
            vram_used_mb: mem
                .as_ref()
                .map(|m| (m.used / (1024 * 1024)) as u32)
                .unwrap_or(0),
            vram_total_mb: mem
                .as_ref()
                .map(|m| (m.total / (1024 * 1024)) as u32)
                .unwrap_or(0),
        })
    }
}
