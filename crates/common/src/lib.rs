//! Snapshot of all telemetry, collected once per poll tick.

pub mod config;
pub mod cpu;
pub mod frametime;
pub mod gpu;
pub mod ram;
pub mod shm;

pub use frametime::FrameStats;

#[derive(Debug, Clone, Default)]
pub struct Telemetry {
    pub gpu: Option<gpu::GpuInfo>,
    pub cpu: Option<cpu::CpuInfo>,
    pub ram: Option<ram::RamInfo>,
    pub frames: Option<FrameStats>,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub fps_current: f64,
    pub fps_avg: f64,
    pub fps_1pct_low: f64,
    pub frametime_ms: f64,
    pub frametimes_ms: Vec<f64>,
}
