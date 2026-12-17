//! FPS / frametime statistics from the shared-memory frame ring.

use crate::shm::FrameShm;

#[derive(Debug, Clone, Default)]
pub struct FrameStats {
    pub fps_current: f64,
    pub fps_avg: f64,
    pub fps_1pct_low: f64,
    /// Mean FPS of the slowest 0.1% of frames (worst-case floor).
    pub fps_0p1pct_low: f64,
    pub frametime_ms: f64,
    /// Mean frametime over the window, ms.
    pub ft_avg_ms: f64,
    pub ft_min_ms: f64,
    pub ft_max_ms: f64,
    /// Median (p50), 95th / 99th / 99.9th percentile frametimes, ms.
    pub ft_p50_ms: f64,
    pub ft_p95_ms: f64,
    pub ft_p99_ms: f64,
    pub ft_p999_ms: f64,
    pub ft_stddev_ms: f64,
    /// Frames in the window.
    pub frame_count: usize,
    /// Stutter spikes: frametimes > 2x the window median.
    pub spike_count: usize,
    /// Spikes over absolute thresholds.
    pub spike_gt33_count: usize,
    pub spike_gt50_count: usize,
    /// Newest last, in ms. Length = number of samples in window.
    pub frametimes_ms: Vec<f64>,
}

/// Compute stats from timestamps (ns, oldest first) observed at `now_ns`.
/// `window_ns` is the averaging window (e.g. 2s). 1% low is the mean of the
/// slowest 1% of frames (i.e., the longest frametimes, bottom 1% of FPS).
pub fn compute(now_ns: u64, _window_ns: u64, timestamps: &[u64]) -> FrameStats {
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
    stats.frame_count = deltas.len();

    // Current FPS: inverse of the most recent frametime, smoothed over last ~10 frames
    let recent = &deltas[deltas.len().saturating_sub(10)..];
    let recent_mean: f64 = recent.iter().sum::<f64>() / recent.len() as f64;
    stats.fps_current = if recent_mean > 0.0 { 1000.0 / recent_mean } else { 0.0 };

    // Average FPS over the whole window
    stats.fps_avg = (timestamps.len() - 1) as f64 / (span_ns as f64 / 1e9);

    // Distribution stats from deltas sorted longest-first.
    let n = deltas.len();
    let mut sorted = deltas.clone();
    sorted.sort_by(|a, b| b.partial_cmp(a).unwrap()); // longest first

    let worst_mean = |k: usize| -> f64 {
        let k = k.max(1).min(n);
        sorted[..k].iter().sum::<f64>() / k as f64
    };
    // 1% / 0.1% low: mean of the worst k% of frametimes -> FPS equivalent.
    // Use ceil so a 200-frame sample still counts its 2 worst frames.
    let n1 = (n as f64 * 0.01).ceil() as usize;
    stats.fps_1pct_low = fps_from_mean(worst_mean(n1));
    let n01 = (n as f64 * 0.001).ceil() as usize;
    stats.fps_0p1pct_low = fps_from_mean(worst_mean(n01));

    // Mean / min / max frametime
    stats.ft_avg_ms = deltas.iter().sum::<f64>() / n as f64;
    stats.ft_min_ms = sorted[n - 1];
    stats.ft_max_ms = sorted[0];
    stats.ft_stddev_ms = {
        let mean = stats.ft_avg_ms;
        let var = deltas.iter().map(|d| (d - mean) * (d - mean)).sum::<f64>() / n as f64;
        var.sqrt()
    };

    // Percentiles from the longest-first sorted list: the k-th largest
    // frametime is approximately the (100 - 100k/n)th percentile.
    let pctl = |frac: f64| -> f64 {
        let k = ((n as f64 * frac).ceil() as usize).clamp(1, n);
        sorted[k - 1]
    };
    stats.ft_p50_ms = pctl(0.5);
    stats.ft_p95_ms = pctl(0.05);
    stats.ft_p99_ms = pctl(0.01);
    stats.ft_p999_ms = pctl(0.001);

    // Stutter spikes: frametimes > 2x the median, plus absolute thresholds
    let median = stats.ft_p50_ms;
    stats.spike_count = deltas.iter().filter(|d| **d > 2.0 * median).count();
    stats.spike_gt33_count = deltas.iter().filter(|d| **d > 33.0).count();
    stats.spike_gt50_count = deltas.iter().filter(|d| **d > 50.0).count();

    stats
}

fn fps_from_mean(mean_ms: f64) -> f64 {
    if mean_ms > 0.0 {
        1000.0 / mean_ms
    } else {
        0.0
    }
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
