//! Snapshot of all telemetry, collected once per poll tick.

pub mod bg_snapshot;
pub mod config;
pub mod cpu;
pub mod disk;
pub mod frametime;
pub mod gpu;
pub mod logger;
pub mod recorder;
pub mod meta;
pub mod ram;
pub mod shm;
pub mod sysinfo;

pub use frametime::FrameStats;

#[derive(Debug, Clone, Default)]
pub struct Telemetry {
    pub gpu: Option<gpu::GpuInfo>,
    pub cpu: Option<cpu::CpuInfo>,
    pub ram: Option<ram::RamInfo>,
    pub disk: Option<disk::DiskInfo>,
    pub frames: Option<FrameStats>,
    pub pc_latency_ms: f32,
}