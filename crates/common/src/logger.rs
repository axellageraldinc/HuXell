//! Per-session ultra-lightweight telemetry logging.
//!
//! Three files per overlay session inside `[telemetry] path`:
//! `<session>_meta.json` (one-shot metadata, see [meta]),
//! `<session>_metrics.csv` (one row per poll tick, all metrics),
//! `<session>_frametimes.csv` (optional raw per-frame log drained from the
//! existing shm ring — the Vulkan present hot path is untouched).
//!
//! Overhead rules: all reads happen on the existing `poll_interval_ms` sensor
//! tick; rows go through `BufWriter::with_capacity(65536)`, flushed every ~5 s
//! and on drop; everything is fail-safe (missing sensors -> empty cells).

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::{Config, TelemetryConfig};
use crate::meta::SessionMeta;
use crate::shm::{FrameShm, RING_CAPACITY};
use crate::sysinfo::{GameProcReader, SysReader};
use crate::Telemetry;

const FLUSH_EVERY: Duration = Duration::from_secs(5);
const BUF_CAP: usize = 65536;

const HEADER: &str = concat!(
    "timestamp_ms,elapsed_ms,game_pid,",
    "fps_avg,fps_min,fps_max,fps_1pct_low,fps_0_1pct_low,pc_latency_ms,",
    "ft_avg_ms,ft_min_ms,ft_max_ms,ft_p50_ms,ft_p95_ms,ft_p99_ms,ft_p99_9_ms,ft_stddev_ms,",
    "frame_count,stutter_2x_median_count,stutter_gt_33ms_count,stutter_gt_50ms_count,",
    "vram_used_mib,vram_free_mib,vram_total_mib,bar1_used_mib,bar1_free_mib,",
    "game_vram_mib,other_procs_vram_mib,gpu_proc_count,",
    "gpu_util_pct,gpu_mem_ctrl_util_pct,gpu_enc_util_pct,gpu_dec_util_pct,",
    "gpu_clk_gfx_mhz,gpu_clk_sm_mhz,gpu_clk_mem_mhz,gpu_clk_vid_mhz,",
    "gpu_power_w,gpu_power_limit_w,gpu_temp_c,gpu_fan_pct,gpu_pstate,",
    "gpu_throttle_mask,gpu_throttle_reasons,",
    "pcie_tx_kbs,pcie_rx_kbs,pcie_gen,pcie_width,pcie_replay_count,",
    "cpu_total_pct,cpu_user_pct,cpu_sys_pct,cpu_iowait_pct,cpu_irq_pct,cpu_softirq_pct,",
    "cpu_peak_core_pct,cpu_peak_core_id,cpu_top2_core_pct,cpu_top3_core_pct,",
    "cpu_freq_avg_mhz,cpu_freq_max_mhz,cpu_freq_min_mhz,",
    "cpu_temp_c,cpu_power_w,",
    "cpu_ctxt_per_s,cpu_intr_per_s,procs_running,procs_blocked,loadavg_1m,",
    "ram_used_mib,ram_avail_mib,ram_cached_mib,ram_buffers_mib,ram_dirty_mib,ram_writeback_mib,ram_shmem_mib,ram_slab_mib,",
    "swap_used_mib,swap_free_mib,swap_in_pages_s,swap_out_pages_s,sys_pgmajfault_s,",
    "psi_cpu_some_pct,psi_mem_some_pct,psi_mem_full_pct,psi_io_some_pct,psi_io_full_pct,",
    "proc_rss_mib,proc_threads,proc_majflt_s,proc_minflt_s,proc_vol_ctxt_s,proc_nonvol_ctxt_s,",
    "proc_io_read_kbs,proc_io_write_kbs,proc_io_rchar_kbs,proc_io_wchar_kbs,",
    "disk_read_kbs,disk_write_kbs,disk_read_iops,disk_write_iops,disk_read_avg_lat_ms,disk_write_avg_lat_ms,",
    "disk_busy_pct,disk_inflight,nvme_temp_max_c,lib_free_gib,",
    "net_rx_kbs,net_tx_kbs,net_rx_drops_s,net_tx_drops_s,net_rx_errs_s,net_tx_errs_s"
);

fn f64_cell(v: f64) -> String {
    if v.is_finite() {
        format!("{v:.2}")
    } else {
        String::new()
    }
}

fn opt_f64_cell(v: Option<f64>) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{x:.2}"),
        _ => String::new(),
    }
}

pub struct TelemetryLogger {
    dir: PathBuf,
    sid: String,
    meta: SessionMeta,
    metrics: BufWriter<File>,
    frametimes: Option<BufWriter<File>>,
    sys_reader: SysReader,
    game_reader: GameProcReader,
    interval: Duration,
    log_every_tick: bool,
    last_row: Instant,
    last_flush: Instant,
    start: Instant,
    prev_idx: u64,
    last_ft_ts: u64,
    total_frames: u64,
    rows_written: u64,
    game_pid: u32,
    last_fps_avg: f64,
    last_fps_1pct: f64,
    last_fps_0p1: f64,
    session_fts_ms: Vec<f32>,
    recorder: Option<crate::recorder::GsrRecorder>,
}

fn expand_tilde(s: &str) -> PathBuf {
    if s == "~" || s.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(s.trim_start_matches("~").trim_start_matches('/'));
        }
    }
    PathBuf::from(s)
}

impl TelemetryLogger {
    /// Start a logging session; `None` when disabled or files cannot be opened.
    pub fn start(cfg: &TelemetryConfig, hud_cfg: &Config) -> Option<TelemetryLogger> {
        if !cfg.enabled {
            return None;
        }
        let dir = expand_tilde(&cfg.path);
        if std::fs::create_dir_all(&dir).is_err() {
            eprintln!("huxell: telemetry: cannot create {}", dir.display());
            return None;
        }
        let sid = crate::meta::session_id();
        let meta_path = dir.join(format!("{sid}_meta.json"));
        let metrics_path = dir.join(format!("{sid}_metrics.csv"));
        let metrics_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&metrics_path)
            .ok()?;
        let mut metrics = BufWriter::with_capacity(BUF_CAP, metrics_file);
        if cfg.header {
            let _ = writeln!(metrics, "{HEADER}");
        }
        let frametimes = if cfg.log_raw_frametimes {
            let ft_path = dir.join(format!("{sid}_frametimes.csv"));
            let f = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&ft_path)
                .ok()?;
            let mut w = BufWriter::with_capacity(BUF_CAP, f);
            let _ = writeln!(w, "timestamp_ns,frametime_ms");
            Some(w)
        } else {
            None
        };
        let mut meta = SessionMeta::start(hud_cfg, &dir, &sid);
        let video_path = dir.join(format!("{sid}.mp4"));
        let recorder = crate::recorder::GsrRecorder::start(cfg, &video_path);
        if let Some(ref rec) = recorder {
            meta.set_video(rec.meta_json(meta.start_epoch_ms()));
        }
        eprintln!("huxell: telemetry CSV -> {meta_path:?}");
        Some(TelemetryLogger {
            dir,
            sid,
            meta,
            metrics,
            frametimes,
            sys_reader: SysReader::new(),
            game_reader: GameProcReader::new(),
            interval: Duration::from_millis(cfg.interval_ms.max(250)),
            log_every_tick: cfg.interval_ms == 0,
            last_row: Instant::now() - Duration::from_secs(10),
            last_flush: Instant::now(),
            start: Instant::now(),
            prev_idx: 0,
            last_ft_ts: 0,
            total_frames: 0,
            rows_written: 0,
            game_pid: 0,
            last_fps_avg: 0.0,
            last_fps_1pct: 0.0,
            last_fps_0p1: 0.0,
            session_fts_ms: Vec::with_capacity(4096),
            recorder,
        })
    }

    /// One row per call. Called on the sensor poll tick with the merged
    /// snapshot, the presenting game pid (0 = none) and the shm frame ring.
    pub fn poll(&mut self, t: &Telemetry, game_pid: u32, shm: Option<&FrameShm>) {
        if !self.log_every_tick && self.last_row.elapsed() < self.interval {
            return;
        }
        self.last_row = Instant::now();

        // Drain the frame ring into the raw frametimes log (zero hot-path cost).
        if let Some(map) = shm {
            self.drain_frametimes(map);
        }

        // Everything below is strictly on the poll tick, only when enabled.
        let sys = self.sys_reader.read();
        let game = self.game_reader.read(game_pid);
        self.meta.note_game(game_pid);
        self.game_pid = game_pid;
        if let Some(f) = &t.frames {
            self.last_fps_avg = f.fps_avg;
            self.last_fps_1pct = f.fps_1pct_low;
            self.last_fps_0p1 = f.fps_0p1pct_low;
        }

        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let elapsed_ms = self.start.elapsed().as_millis();

        if let Some(ref mut rec) = self.recorder {
            if rec.poll_first_bytes() {
                self.meta.set_video(rec.meta_json(self.meta.start_epoch_ms()));
            }
        }

        let row = build_row(t, &sys, game.as_ref(), timestamp_ms, elapsed_ms, game_pid);
        let _ = self.metrics.write_all(row.as_bytes());
        let _ = self.metrics.write_all(b"\n");
        self.rows_written += 1;

        if self.last_flush.elapsed() >= FLUSH_EVERY {
            self.flush();
        }
    }

    fn drain_frametimes(&mut self, map: &FrameShm) {
        let idx = map.write_idx.load(Ordering::Acquire);
        let Some(w) = self.frametimes.as_mut() else {
            self.prev_idx = idx;
            return;
        };
        if idx == self.prev_idx {
            return;
        }
        let n = idx.wrapping_sub(self.prev_idx);
        let prev = self.prev_idx;
        self.prev_idx = idx;
        // Ring reset or we fell more than a full ring behind: resync, skip.
        if n == 0 || n > RING_CAPACITY as u64 {
            return;
        }
        for offset in 0..n {
            let slot = prev.wrapping_add(offset) & (RING_CAPACITY as u64 - 1);
            let ts = map.timestamps_ns[slot as usize];
            if ts == 0 || ts <= self.last_ft_ts {
                continue;
            }
            match self.last_ft_ts {
                0 => {
                    let _ = writeln!(w, "{ts},");
                }
                _ => {
                    let ft = (ts - self.last_ft_ts) as f64 / 1e6;
                    self.session_fts_ms.push(ft as f32);
                    let _ = writeln!(w, "{ts},{ft:.3}");
                }
            }
            self.last_ft_ts = ts;
            self.total_frames += 1;
        }
    }

    /// Start or stop `gpu-screen-recorder` in-place without restarting the CSV session.
    pub fn set_record_video(&mut self, cfg: &TelemetryConfig) {
        if !cfg.record_video {
            self.recorder = None;
            return;
        }
        if self.recorder.is_none() {
            let video_path = self.dir.join(format!("{}.mp4", self.sid));
            let rec = crate::recorder::GsrRecorder::start(cfg, &video_path);
            if let Some(ref r) = rec {
                self.meta.set_video(r.meta_json(self.meta.start_epoch_ms()));
            }
            self.recorder = rec;
        }
    }

    pub fn flush(&mut self) {
        self.last_flush = Instant::now();
        let _ = self.metrics.flush();
        if let Some(w) = self.frametimes.as_mut() {
            let _ = w.flush();
        }
    }
}

impl Drop for TelemetryLogger {
    fn drop(&mut self) {
        self.recorder = None;
        self.flush();
        if self.rows_written == 0 {
            let _ = std::fs::remove_file(self.dir.join(format!("{}_meta.json", self.sid)));
            let _ = std::fs::remove_file(self.dir.join(format!("{}_metrics.csv", self.sid)));
            let _ = std::fs::remove_file(self.dir.join(format!("{}_frametimes.csv", self.sid)));
            let mp4 = self.dir.join(format!("{}.mp4", self.sid));
            if std::fs::metadata(&mp4).map(|m| m.len() == 0).unwrap_or(false) {
                let _ = std::fs::remove_file(&mp4);
            }
            return;
        }
        let (avg_fps, low_1pct, low_01pct) = if !self.session_fts_ms.is_empty() {
            let mut sorted = self.session_fts_ms.clone();
            sorted.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            let n = sorted.len();
            let mean_all: f64 = sorted.iter().map(|&x| x as f64).sum::<f64>() / n as f64;
            let n1 = ((n as f64 * 0.01).ceil() as usize).clamp(1, n);
            let mean_1: f64 = sorted[..n1].iter().map(|&x| x as f64).sum::<f64>() / n1 as f64;
            let n01 = ((n as f64 * 0.001).ceil() as usize).clamp(1, n);
            let mean_01: f64 = sorted[..n01].iter().map(|&x| x as f64).sum::<f64>() / n01 as f64;
            let inv = |ms: f64| if ms > 0.0 { 1000.0 / ms } else { 0.0 };
            (inv(mean_all), inv(mean_1), inv(mean_01))
        } else {
            (self.last_fps_avg, self.last_fps_1pct, self.last_fps_0p1)
        };
        self.meta.finish(self.total_frames, avg_fps, low_1pct, low_01pct);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_row(
    t: &Telemetry,
    sys: &crate::sysinfo::SysInfo,
    game: Option<&crate::sysinfo::GameProcInfo>,
    timestamp_ms: u64,
    elapsed_ms: u128,
    game_pid: u32,
) -> String {
    let f = |v: f64| f64_cell(v);
    let fr = t.frames.as_ref();
    let inv_fps = |ft_ms: f64| if ft_ms > 0.0 { 1000.0 / ft_ms } else { f64::NAN };

    let (_ram_used_mib, ram_line) = match &t.ram {
        Some(r) => {
            let rl = |v: f64| opt_f64_cell(Some(v));
            (
                (r.total_gib as f64 * 1024.0 - r.avail_mib as f64).max(0.0),
                (
                    rl(r.total_gib as f64 * 1024.0 - r.avail_mib as f64),
                    rl(r.avail_mib as f64),
                    rl(r.cached_mib as f64),
                    rl(r.buffers_mib as f64),
                    rl(r.dirty_mib as f64),
                    rl(r.writeback_mib as f64),
                    rl(r.shmem_mib as f64),
                    rl(r.slab_mib as f64),
                    rl(r.swap_used_mib as f64),
                    rl(r.swap_free_mib as f64),
                    rl(r.swap_in_pages_s),
                    rl(r.swap_out_pages_s),
                    rl(r.pgmajfault_s),
                ),
            )
        }
        None => (
            f64::NAN,
            (
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ),
        ),
    };

    let g = t.gpu.as_ref();
    let c = t.cpu.as_ref();
    let d = t.disk.as_ref();

    format!(
        "{timestamp_ms},{elapsed_ms},{game_pid},\
{fps_avg},{fps_min},{fps_max},{fps_1l},{fps_01l},{pc_lat},\
{ft_avg},{ft_min},{ft_max},{ft_p50},{ft_p95},{ft_p99},{ft_p999},{ft_sd},\
{frame_count},{sp2x},{sp33},{sp50},\
{vru},{vrf},{vrt},{bru},{brf},\
{gvr},{opr},{gpc},\
{gu},{gmu},{geu},{gdu},\
{gcx},{gsm},{gmm},{gvid},\
{gpw},{gpl},{gtc},{gfan},{gps},\
{gtb},{gtn},\
{ptx},{prx},{pgen},{pwidth},{preplay},\
{cu},{cuser},{csys},{ciow},{cirr},{csirq},\
{cpk},{cpkid},{ct2},{ct3},\
{cfavg},{cfmax},{cfmin},\
{ctemp},{cpow},\
{cctxt},{cintr},{crun},{cblock},{cload},\
{ru},{ra},{rc},{rb},{rd},{rwb},{rsh},{rsl},\
{su},{sf},{sin},{sout},{pmaj},\
{psic},{psim},{pimf},{psio},{piof},\
{prss},{pthr},{pmajflt},{pminflt},{pvctx},{pnvctx},\
{prbk},{pwbk},{prch},{pwch},\
{drk},{dwk},{drip},{dwip},{drl},{dwl},\
{dbus},{din},{nvmt},{lfree},\
{nrx},{ntx},{nrxd},{ntxd},{nrxe},{ntxe}",
        fps_avg = fr.map(|s| f(s.fps_avg)).unwrap_or_default(),
        fps_min = fr.map(|s| f(inv_fps(s.ft_max_ms))).unwrap_or_default(),
        fps_max = fr.map(|s| f(inv_fps(s.ft_min_ms))).unwrap_or_default(),
        fps_1l = fr.map(|s| f(s.fps_1pct_low)).unwrap_or_default(),
        fps_01l = fr.map(|s| f(s.fps_0p1pct_low)).unwrap_or_default(),
        pc_lat = if t.pc_latency_ms > 0.0 {
            f(t.pc_latency_ms as f64)
        } else {
            String::new()
        },
        ft_avg = fr.map(|s| f(s.ft_avg_ms)).unwrap_or_default(),
        ft_min = fr.map(|s| f(s.ft_min_ms)).unwrap_or_default(),
        ft_max = fr.map(|s| f(s.ft_max_ms)).unwrap_or_default(),
        ft_p50 = fr.map(|s| f(s.ft_p50_ms)).unwrap_or_default(),
        ft_p95 = fr.map(|s| f(s.ft_p95_ms)).unwrap_or_default(),
        ft_p99 = fr.map(|s| f(s.ft_p99_ms)).unwrap_or_default(),
        ft_p999 = fr.map(|s| f(s.ft_p999_ms)).unwrap_or_default(),
        ft_sd = fr.map(|s| f(s.ft_stddev_ms)).unwrap_or_default(),
        frame_count = fr.map(|s| s.frame_count.to_string()).unwrap_or_default(),
        sp2x = fr.map(|s| s.spike_count.to_string()).unwrap_or_default(),
        sp33 = fr.map(|s| s.spike_gt33_count.to_string()).unwrap_or_default(),
        sp50 = fr.map(|s| s.spike_gt50_count.to_string()).unwrap_or_default(),
        vru = g.map(|x| x.vram_used_mb.to_string()).unwrap_or_default(),
        vrf = g.map(|x| x.vram_free_mb.to_string()).unwrap_or_default(),
        vrt = g.map(|x| x.vram_total_mb.to_string()).unwrap_or_default(),
        bru = g.map(|x| x.bar1_used_mb.to_string()).unwrap_or_default(),
        brf = g.map(|x| x.bar1_free_mb.to_string()).unwrap_or_default(),
        gvr = g.map(|x| x.game_vram_mb.to_string()).unwrap_or_default(),
        opr = g.map(|x| x.other_procs_vram_mb.to_string()).unwrap_or_default(),
        gpc = g.map(|x| x.gpu_proc_count.to_string()).unwrap_or_default(),
        gu = g.map(|x| x.util_percent.to_string()).unwrap_or_default(),
        gmu = g.map(|x| x.mem_util_percent.to_string()).unwrap_or_default(),
        geu = g.map(|x| x.enc_util_percent.to_string()).unwrap_or_default(),
        gdu = g.map(|x| x.dec_util_percent.to_string()).unwrap_or_default(),
        gcx = g.map(|x| x.core_clock_mhz.to_string()).unwrap_or_default(),
        gsm = g.map(|x| x.sm_clock_mhz.to_string()).unwrap_or_default(),
        gmm = g.map(|x| x.mem_clock_mhz.to_string()).unwrap_or_default(),
        gvid = g.map(|x| x.vid_clock_mhz.to_string()).unwrap_or_default(),
        gpw = g.map(|x| f(x.power_w as f64)).unwrap_or_default(),
        gpl = g.map(|x| f(x.power_limit_w as f64)).unwrap_or_default(),
        gtc = g.map(|x| x.temp_c.to_string()).unwrap_or_default(),
        gfan = g.map(|x| x.fan_percent.to_string()).unwrap_or_default(),
        gps = g.map(|x| x.pstate.clone()).unwrap_or_default(),
        gtb = g.map(|x| format!("{:#x}", x.throttle_bits)).unwrap_or_default(),
        gtn = g.map(|x| crate::gpu::throttle_names(x.throttle_bits)).unwrap_or_default(),
        ptx = g.map(|x| x.pcie_tx_kibs.to_string()).unwrap_or_default(),
        prx = g.map(|x| x.pcie_rx_kibs.to_string()).unwrap_or_default(),
        pgen = g.map(|x| x.pcie_link_gen.to_string()).unwrap_or_default(),
        pwidth = g.map(|x| x.pcie_link_width.to_string()).unwrap_or_default(),
        preplay = g.map(|x| x.pcie_replay_count.to_string()).unwrap_or_default(),
        cu = c.map(|x| f(x.util_percent as f64)).unwrap_or_default(),
        cuser = c.map(|x| f(x.user_pct as f64)).unwrap_or_default(),
        csys = c.map(|x| f(x.sys_pct as f64)).unwrap_or_default(),
        ciow = c.map(|x| f(x.iowait_pct as f64)).unwrap_or_default(),
        cirr = c.map(|x| f(x.irq_pct as f64)).unwrap_or_default(),
        csirq = c.map(|x| f(x.softirq_pct as f64)).unwrap_or_default(),
        cpk = c.map(|x| f(x.peak_core_pct as f64)).unwrap_or_default(),
        cpkid = c.map(|x| x.peak_core_id.to_string()).unwrap_or_default(),
        ct2 = c.map(|x| f(x.top2_core_pct as f64)).unwrap_or_default(),
        ct3 = c.map(|x| f(x.top3_core_pct as f64)).unwrap_or_default(),
        cfavg = c.map(|x| x.clock_avg_mhz.to_string()).unwrap_or_default(),
        cfmax = c.map(|x| x.clock_max_mhz.to_string()).unwrap_or_default(),
        cfmin = c.map(|x| x.clock_min_mhz.to_string()).unwrap_or_default(),
        ctemp = c.map(|x| f(x.temp_c as f64)).unwrap_or_default(),
        cpow = c.map(|x| f(x.power_w as f64)).unwrap_or_default(),
        cctxt = c.map(|x| f(x.ctxt_per_s)).unwrap_or_default(),
        cintr = c.map(|x| f(x.intr_per_s)).unwrap_or_default(),
        crun = c.map(|x| x.procs_running.to_string()).unwrap_or_default(),
        cblock = c.map(|x| x.procs_blocked.to_string()).unwrap_or_default(),
        cload = c.map(|x| f(x.loadavg_1m)).unwrap_or_default(),
        ru = ram_line.0,
        ra = ram_line.1,
        rc = ram_line.2,
        rb = ram_line.3,
        rd = ram_line.4,
        rwb = ram_line.5,
        rsh = ram_line.6,
        rsl = ram_line.7,
        su = ram_line.8,
        sf = ram_line.9,
        sin = ram_line.10,
        sout = ram_line.11,
        pmaj = ram_line.12,
        psic = f(sys.psi_cpu_some_pct as f64),
        psim = f(sys.psi_mem_some_pct as f64),
        pimf = f(sys.psi_mem_full_pct as f64),
        psio = f(sys.psi_io_some_pct as f64),
        piof = f(sys.psi_io_full_pct as f64),
        prss = game.map(|x| f(x.rss_mib as f64)).unwrap_or_default(),
        pthr = game.map(|x| x.threads.to_string()).unwrap_or_default(),
        pmajflt = game.map(|x| f(x.majflt_s)).unwrap_or_default(),
        pminflt = game.map(|x| f(x.minflt_s)).unwrap_or_default(),
        pvctx = game.map(|x| f(x.vol_ctxt_s)).unwrap_or_default(),
        pnvctx = game.map(|x| f(x.nonvol_ctxt_s)).unwrap_or_default(),
        prbk = game.map(|x| f(x.io_read_kbs as f64)).unwrap_or_default(),
        pwbk = game.map(|x| f(x.io_write_kbs as f64)).unwrap_or_default(),
        prch = game.map(|x| f(x.io_rchar_kbs as f64)).unwrap_or_default(),
        pwch = game.map(|x| f(x.io_wchar_kbs as f64)).unwrap_or_default(),
        drk = d.map(|x| f(x.read_kibs as f64)).unwrap_or_default(),
        dwk = d.map(|x| f(x.write_kibs as f64)).unwrap_or_default(),
        drip = d.map(|x| f(x.read_iops as f64)).unwrap_or_default(),
        dwip = d.map(|x| f(x.write_iops as f64)).unwrap_or_default(),
        drl = d.map(|x| f(x.read_avg_lat_ms as f64)).unwrap_or_default(),
        dwl = d.map(|x| f(x.write_avg_lat_ms as f64)).unwrap_or_default(),
        dbus = d.map(|x| f(x.busy_percent as f64)).unwrap_or_default(),
        din = d.map(|x| x.inflight.to_string()).unwrap_or_default(),
        nvmt = d.and_then(|x| x.nvme_temp_max_c).map(|x| f(x as f64)).unwrap_or_default(),
        lfree = d.and_then(|x| x.lib_free_gib).map(|x| f(x as f64)).unwrap_or_default(),
        nrx = f(sys.net_rx_kbs as f64),
        ntx = f(sys.net_tx_kbs as f64),
        nrxd = f(sys.net_rx_drops_s as f64),
        ntxd = f(sys.net_tx_drops_s as f64),
        nrxe = f(sys.net_rx_errs_s as f64),
        ntxe = f(sys.net_tx_errs_s as f64),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_returns_none() {
        let cfg = TelemetryConfig::default();
        assert!(TelemetryLogger::start(&cfg, &Config::default()).is_none());
    }

    #[test]
    fn writes_rows_and_files() {
        let dir = std::env::temp_dir().join(format!("huxell-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = TelemetryConfig {
            enabled: true,
            path: dir.to_str().unwrap().to_string(),
            interval_ms: 0,
            header: true,
            log_raw_frametimes: true,
            ..Default::default()
        };
        let t = Telemetry::default();
        {
            let mut log = TelemetryLogger::start(&cfg, &Config::default()).expect("start");
            log.poll(&t, 0, None);
            log.poll(&t, 0, None);
        }
        let metrics: Vec<String> = std::fs::read_to_string(
            std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .find(|e| e.path().to_string_lossy().contains("_metrics.csv"))
                .unwrap()
                .path(),
        )
        .unwrap()
        .lines()
        .map(|s| s.to_string())
        .collect();
        assert!(metrics[0].starts_with("timestamp_ms,"));
        assert_eq!(metrics.len(), 3); // header + 2 rows
        assert!(metrics[1].split(',').count() == HEADER.split(',').count());
        // meta.json exists and has an end section after drop
        let meta_path = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .find(|e| e.path().to_string_lossy().contains("_meta.json"))
            .unwrap()
            .path();
        let meta = std::fs::read_to_string(meta_path).unwrap();
        assert!(meta.contains("session_end"));
        std::fs::remove_dir_all(&dir).ok();
    }
}