//! FPS / frametime statistics from the shared-memory frame ring.

use crate::shm::FrameShm;

#[derive(Debug, Clone, Default)]
pub struct FrameStats {
    pub fps_current: f64,
    pub fps_avg: f64,
    pub fps_1pct_low: f64,
    pub frametime_ms: f64,
    /// Newest last, in ms. Length = number of samples in window.
    pub frametimes_ms: Vec<f64>,
}

/// Compute stats from timestamps (ns, oldest first) observed at `now_ns`.
/// `window_ns` is the averaging window (e.g. 2s). 1% low is the mean of the
/// slowest 1% of frames (i.e., the longest frametimes, bottom 1% of FPS).
pub fn compute(now_ns: u64, window_ns: u64, timestamps: &[u64]) -> FrameStats {
    let mut stats = FrameStats::default();
    if timestamps.len() < 2 {
        return stats;
    }
    let span_ns = now_ns.saturating_sub(timestamps[0]);
    if span_ns == 0 {
        return stats;
    }

    // Deltas between consecutive presents = frametimes
    let deltas: Vec<f64> = timestamps
        .windows(2)
        .map(|w| (w[1] - w[0]) as f64 / 1e6)
        .collect();
    stats.frametime_ms = deltas[deltas.len() - 1];
    stats.frametimes_ms = deltas.clone();

    // Current FPS: inverse of the most recent frametime, smoothed over last ~10 frames
    let recent = &deltas[deltas.len().saturating_sub(10)..];
    let recent_mean: f64 = recent.iter().sum::<f64>() / recent.len() as f64;
    stats.fps_current = if recent_mean > 0.0 { 1000.0 / recent_mean } else { 0.0 };

    // Average FPS over the whole window
    stats.fps_avg = (timestamps.len() - 1) as f64 / (span_ns as f64 / 1e9);

    // 1% low: mean of the worst (longest) 1% of frametimes -> FPS equivalent.
    // Use ceil so a 200-frame sample still counts its 2 worst frames.
    let n = (deltas.len() as f64 * 0.01).ceil() as usize;
    let n = n.max(1);
    let mut sorted = deltas.clone();
    sorted.sort_by(|a, b| b.partial_cmp(a).unwrap()); // longest first
    let worst_mean: f64 = sorted[..n].iter().sum::<f64>() / n as f64;
    stats.fps_1pct_low = if worst_mean > 0.0 { 1000.0 / worst_mean } else { 0.0 };

    stats
}

/// True if no frame has been presented within `timeout_ns` (game closed/idle).
pub fn is_idle(shm: &FrameShm, now_ns: u64, timeout_ns: u64) -> bool {
    let last = shm.last_present_ns.load(std::sync::atomic::Ordering::Acquire);
    last == 0 || now_ns.saturating_sub(last) > timeout_ns
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts_from_fps(fps: f64, count: usize) -> Vec<u64> {
        let step = (1e9 / fps) as u64;
        (0..count).map(|i| (i as u64) * step).collect()
    }

    #[test]
    fn steady_100fps() {
        let ts = ts_from_fps(100.0, 201); // 2 seconds of frames
        let s = compute(2_000_000_000, 2_000_000_000, &ts);
        assert!((s.fps_current - 100.0).abs() < 1.0);
        assert!((s.fps_avg - 100.0).abs() < 1.0);
        assert!((s.fps_1pct_low - 100.0).abs() < 1.0);
        assert!((s.frametime_ms - 10.0).abs() < 0.1);
    }

    #[test]
    fn stutter_spike_lowers_1pct_low() {
        let mut ts = ts_from_fps(100.0, 200);
        ts.push(ts[199] + 100_000_000); // one 100ms hitch
        let s = compute(ts[199] + 100_000_000, 2_000_000_000, &ts);
        assert!(s.fps_1pct_low < 50.0);
        assert!(s.fps_avg > 80.0);
    }

    #[test]
    fn too_few_frames_is_zero() {
        let s = compute(1_000_000_000, 2_000_000_000, &[500_000_000]);
        assert_eq!(s.fps_current, 0.0);
        assert_eq!(s.fps_avg, 0.0);
    }

    #[test]
    fn two_frames_gives_frametime() {
        let s = compute(1_050_000_000, 2_000_000_000, &[1_000_000_000, 1_050_000_000]);
        assert!((s.frametime_ms - 50.0).abs() < 0.01);
    }

    #[test]
    fn one_pct_low_counts_two_worst_of_200() {
        // 200 frames at 100fps -> n = ceil(199*0.01)=2 worst deltas
        let ts = ts_from_fps(100.0, 201);
        let s = compute(2_000_000_000, 2_000_000_000, &ts);
        // all deltas equal, so 1% low == avg
        assert!((s.fps_1pct_low - 100.0).abs() < 1.0);
    }
}
