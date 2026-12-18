//! Lock-free shared memory layout shared between the C Vulkan layer and the Rust overlay.
//! The `#[repr(C)]` layout here MUST match `vk-layer/huxell_vk.c` exactly.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub const SHM_NAME: &str = "/huxell-frames";

/// CLOCK_MONOTONIC nanoseconds — the clock the Vulkan layer records with.
pub fn mono_now_ns() -> u64 {
    let mut ts = std::mem::MaybeUninit::<libc::timespec>::uninit();
    unsafe {
        if libc::clock_gettime(libc::CLOCK_MONOTONIC, ts.as_mut_ptr()) != 0 {
            return 0;
        }
        let ts = ts.assume_init();
        (ts.tv_sec as u64).wrapping_mul(1_000_000_000) + (ts.tv_nsec as u64)
    }
}
pub const SHM_PATH: &str = "/dev/shm/huxell-frames";
pub const RING_CAPACITY: usize = 4096; // power of two; ~22s @ 180 FPS
pub const MAGIC: u32 = 0x4855584C; // "HUXL"
pub const VERSION: u32 = 2;

#[repr(C)]
pub struct FrameShm {
    pub magic: u32,
    pub version: u32,
    pub active_pid: u32,
    pub pc_latency_us: AtomicU32,
    pub write_idx: AtomicU64,
    pub last_present_ns: AtomicU64,
    pub timestamps_ns: [u64; RING_CAPACITY],
}

impl FrameShm {
    /// # Safety
    /// `ptr` must point to a mapped `FrameShm`-sized region.
    pub unsafe fn from_ptr<'a>(ptr: *const libc::c_void) -> &'a FrameShm {
        &*(ptr as *const FrameShm)
    }

    pub fn validate(&self) -> bool {
        self.magic == MAGIC && self.version == VERSION
    }

    /// Latest NVIDIA Reflex PC Latency in milliseconds, or `0.0` when unavailable.
    pub fn pc_latency_ms(&self) -> f32 {
        let us = self.pc_latency_us.load(Ordering::Acquire);
        if us == 0 {
            0.0
        } else {
            us as f32 / 1000.0
        }
    }

    /// Collect present timestamps within the last `window_ns`, oldest first.
    /// Lock-free: reads `write_idx` once (release store by the layer), then reads
    /// ring slots; a racing writer may give one torn/absent slot, which is harmless.
    pub fn frames_in_window(&self, now_ns: u64, window_ns: u64) -> Vec<u64> {
        let idx = self.write_idx.load(Ordering::Acquire) as usize;
        let mut out = Vec::with_capacity(RING_CAPACITY.min(1024));
        // Walk backwards from idx; timestamps are monotonic.
        for i in 0..RING_CAPACITY {
            let slot = (idx.wrapping_sub(i + 1)) & (RING_CAPACITY - 1);
            let ts = self.timestamps_ns[slot];
            if ts == 0 || now_ns.saturating_sub(ts) > window_ns {
                break;
            }
            out.push(ts);
        }
        out.reverse(); // oldest first
        out
    }
}

/// Open and map the existing shm region created by the Vulkan layer.
/// Returns None if the layer hasn't created it yet.
pub struct ShmMapping {
    ptr: *mut libc::c_void,
    len: usize,
}

impl ShmMapping {
    pub fn shm(&self) -> &FrameShm {
        unsafe { FrameShm::from_ptr(self.ptr) }
    }
}

impl Drop for ShmMapping {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.ptr, self.len) };
    }
}

unsafe impl Send for ShmMapping {}

pub fn open_frames_shm() -> Option<ShmMapping> {
    let path = std::ffi::CString::new(SHM_PATH).ok()?;
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
        if fd < 0 {
            return None;
        }
        let len = std::mem::size_of::<FrameShm>();
        let ptr = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            fd,
            0,
        );
        libc::close(fd);
        if ptr == libc::MAP_FAILED {
            return None;
        }
        let shm = FrameShm::from_ptr(ptr);
        if !shm.validate() {
            eprintln!(
                "huxell: shm validate failed magic={:#x} version={} (size {} vs {})",
                shm.magic, shm.version, len, 32800
            );
            libc::munmap(ptr, len);
            return None;
        }
        Some(ShmMapping { ptr, len })
    }
}

/// Compute PC Latency in milliseconds from VK_NV_low_latency2 frame report timestamps (in microseconds).
/// Falls back to `sim_start_us` if `input_sample_us == 0`, or `render_submit_start_us` if both are `0`.
/// Returns `0.0` for invalid or zero deltas.
pub fn compute_pc_latency_ms(
    present_end_us: u64,
    input_sample_us: u64,
    sim_start_us: u64,
    render_submit_start_us: u64,
) -> f32 {
    let start_us = if input_sample_us > 0 {
        input_sample_us
    } else if sim_start_us > 0 {
        sim_start_us
    } else {
        render_submit_start_us
    };
    if start_us == 0 || present_end_us <= start_us {
        return 0.0;
    }
    let delta_us = present_end_us - start_us;
    if delta_us > 10_000_000 {
        return 0.0;
    }
    delta_us as f32 / 1000.0
}

#[cfg(test)]
mod tests {
    use super::compute_pc_latency_ms;

    #[test]
    fn uses_input_sample_when_present() {
        let ms = compute_pc_latency_ms(25_500, 10_000, 12_000, 15_000);
        assert!((ms - 15.5).abs() < 1e-4);
    }

    #[test]
    fn falls_back_to_sim_start_when_input_zero() {
        let ms = compute_pc_latency_ms(25_500, 0, 12_000, 15_000);
        assert!((ms - 13.5).abs() < 1e-4);
    }

    #[test]
    fn falls_back_to_render_submit_when_both_zero() {
        let ms = compute_pc_latency_ms(25_500, 0, 0, 15_000);
        assert!((ms - 10.5).abs() < 1e-4);
    }

    #[test]
    fn returns_zero_for_invalid_or_zero_deltas() {
        assert_eq!(compute_pc_latency_ms(25_500, 0, 0, 0), 0.0);
        assert_eq!(compute_pc_latency_ms(10_000, 10_000, 0, 0), 0.0);
        assert_eq!(compute_pc_latency_ms(9_000, 10_000, 0, 0), 0.0);
        assert_eq!(compute_pc_latency_ms(20_000_001, 10_000, 0, 0), 0.0);
    }
}
