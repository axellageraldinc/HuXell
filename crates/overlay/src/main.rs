//! HuXell overlay daemon: polls telemetry, renders HUD, manages visibility.

mod control;
mod layout;
mod renderer;
mod tray;
mod wayland;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use huxell_common::config::{Config, Position};
use huxell_common::recorder::{
    capture_timestamp, expand_tilde, spawn_screenshot, GsrRecorder, VideoParams,
};
use huxell_common::{cpu::CpuReader, gpu::GpuReader, shm, Telemetry};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

const TOAST_SECS: Duration = Duration::from_secs(3);

/// vraxell writes this lock while plasmashell (and with it the Plasma
/// notification daemon) is paused for a game.
fn vraxell_active() -> bool {
    std::path::Path::new("/tmp/vraxell-gaming.lock").exists()
}

fn now_ns() -> u64 {
    shm::mono_now_ns()
}

/// Set by SIGTERM/SIGINT so the loop exits through Drop (flush + meta footer).
static QUIT_SIGNAL: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_quit_signal(_: libc::c_int) {
    QUIT_SIGNAL.store(true, Ordering::Relaxed);
}

fn install_signal_handlers() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_quit_signal as libc::sighandler_t;
        sa.sa_flags = libc::SA_SIGINFO;
        libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
        libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
    }
}

fn anchor_for(pos: Position) -> Anchor {
    match pos {
        Position::TopLeft => Anchor::Top | Anchor::Left,
        Position::TopCenter => Anchor::Top,
        Position::TopRight => Anchor::Top | Anchor::Right,
        Position::BottomLeft => Anchor::Bottom | Anchor::Left,
        Position::BottomCenter => Anchor::Bottom,
        Position::BottomRight => Anchor::Bottom | Anchor::Right,
    }
}

/// Returns `(top, right, bottom, left)` layer-shell margins.
fn margins_for(pos: Position, ox: i32, oy: i32) -> (i32, i32, i32, i32) {
    match pos {
        Position::TopLeft => (oy, 0, 0, ox),
        Position::TopCenter => (oy, (-ox).max(0), 0, ox.max(0)),
        Position::TopRight => (oy, ox, 0, 0),
        Position::BottomLeft => (0, 0, oy, ox),
        Position::BottomCenter => (0, (-ox).max(0), oy, ox.max(0)),
        Position::BottomRight => (0, ox, oy, 0),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Visibility {
    Auto,
    ForcedOn,
    ForcedOff,
}

fn main() {
    install_signal_handlers();
    let config_path = std::env::var("HUXELL_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let mut p = std::env::var("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| {
                    let mut h = std::env::var("HOME")
                        .map(PathBuf::from)
                        .expect("HOME not set");
                    h.push(".config");
                    h
                });
            p.push("huxell/config.toml");
            p
        });

    let mut cfg = match Config::load(&config_path) {
        Ok(c) => c,
        Err(_) => {
            let c = Config::default();
            let _ = c.save(&config_path);
            c
        }
    };
    let mut config_mtime = std::fs::metadata(&config_path)
        .and_then(|m| m.modified())
        .ok();

    let mut gpu = GpuReader::new();
    let mut cpu_reader = CpuReader::new();
    let mut ram_reader = huxell_common::ram::RamReader::new();
    let mut disk_reader = huxell_common::disk::DiskReader::new();
    let mut logger = huxell_common::logger::TelemetryLogger::start(&cfg.telemetry, &cfg);
    let mut prev_rec_state = recording_state(&logger, &cfg);
    notify_recording_change((false, false), prev_rec_state);
    let telemetry = Arc::new(Mutex::new(Telemetry::default()));
    let visibility = Arc::new(Mutex::new(Visibility::Auto));
    let shown_flag = Arc::new(AtomicBool::new(false));
    let quit = Arc::new(AtomicBool::new(false));

    // Native KDE Plasma system tray icon (left-click toggles, right-click opens menu)
    let _tray_handle = tray::spawn_tray(
        Arc::clone(&visibility),
        Arc::clone(&shown_flag),
        Arc::clone(&quit),
    );

    let telemetry_toggle_req = Arc::new(AtomicBool::new(false));
    let screenshot_req = Arc::new(AtomicBool::new(false));
    let record_toggle_req = Arc::new(AtomicBool::new(false));

    // Control command thread
    {
        let visibility = Arc::clone(&visibility);
        let shown_flag = Arc::clone(&shown_flag);
        let quit = Arc::clone(&quit);
        let telemetry_toggle_req = Arc::clone(&telemetry_toggle_req);
        let screenshot_req = Arc::clone(&screenshot_req);
        let record_toggle_req = Arc::clone(&record_toggle_req);
        let cfg_path = config_path.clone();
        std::thread::spawn(move || {
            let server = match control::ControlServer::new(cfg_path) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("huxell: control socket: {e}");
                    return;
                }
            };
            loop {
                let is_shown = shown_flag.load(Ordering::Relaxed);
                for cmd in server.poll(is_shown) {
                    let mut vis = visibility.lock().unwrap();
                    match cmd {
                        control::Command::Toggle => {
                            *vis = if is_shown {
                                Visibility::ForcedOff
                            } else {
                                Visibility::ForcedOn
                            };
                        }
                        control::Command::TelemetryToggle => {
                            telemetry_toggle_req.store(true, Ordering::Relaxed);
                        }
                        control::Command::Screenshot => {
                            screenshot_req.store(true, Ordering::Relaxed);
                        }
                        control::Command::RecordToggle => {
                            record_toggle_req.store(true, Ordering::Relaxed);
                        }
                        control::Command::Show => *vis = Visibility::ForcedOn,
                        control::Command::Hide => *vis = Visibility::ForcedOff,
                        control::Command::Auto => *vis = Visibility::Auto,
                        control::Command::Status => {}
                        control::Command::Quit => {
                            quit.store(true, Ordering::Relaxed);
                            return;
                        }
                    }
                }
                if quit.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        });
    }

    let mut shm_map: Option<shm::ShmMapping> = None;
    let mut frametime_history: Vec<f64> = Vec::new();
    let mut last_sensor_poll = Instant::now() - Duration::from_secs(10);
    let mut last_frame_stats = Instant::now() - Duration::from_secs(10);
    let mut last_graph = Instant::now() - Duration::from_secs(10);
    let mut game_active = false;
    let mut cached_renderer: Option<renderer::Renderer> = renderer::Renderer::new(cfg.font_size);

    // On-demand capture state (screenshot + standalone recording). All `None`
    // when idle: zero overhead, gsr is only spawned on hotkey press.
    let mut toast: Option<(String, Instant)> = None;
    let mut screenshot_child: Option<std::process::Child> = None;
    let mut screenshot_path: Option<PathBuf> = None;
    let mut standalone_rec: Option<GsrRecorder> = None;

    let mut wl = match wayland::WaylandState::connect() {
        Some(w) => w,
        None => {
            eprintln!("huxell: no Wayland display, exiting");
            std::process::exit(1);
        }
    };
    let mut shown = false;

    loop {
        if quit.load(Ordering::Relaxed) || QUIT_SIGNAL.load(Ordering::Relaxed) {
            break;
        }
        let frame_start = Instant::now();

        // Config live reload (mtime check)
        if let Ok(md) = std::fs::metadata(&config_path) {
            let mtime = md.modified().ok();
            if mtime != config_mtime {
                config_mtime = mtime;
                if let Ok(new_cfg) = Config::load(&config_path) {
                    let auto_changed = new_cfg.auto_show_on_game != cfg.auto_show_on_game;
                    let session_restart_needed = new_cfg.telemetry.path != cfg.telemetry.path
                        || new_cfg.telemetry.enabled != cfg.telemetry.enabled;
                    let video_toggle_only = !session_restart_needed
                        && new_cfg.telemetry.record_video != cfg.telemetry.record_video;
                    let video_params_changed = !session_restart_needed
                        && new_cfg.telemetry.record_video
                        && (new_cfg.telemetry.video_output != cfg.telemetry.video_output
                            || new_cfg.telemetry.video_fps != cfg.telemetry.video_fps
                            || new_cfg.telemetry.video_codec != cfg.telemetry.video_codec
                            || new_cfg.telemetry.video_quality != cfg.telemetry.video_quality);
                    cfg = new_cfg;
                    if auto_changed {
                        *visibility.lock().unwrap() = Visibility::Auto;
                    }
                    if session_restart_needed {
                        // Drop the old session (flushes CSV/meta and stops GSR) before starting a new one.
                        logger = None;
                        logger = huxell_common::logger::TelemetryLogger::start(&cfg.telemetry, &cfg);
                    } else if video_params_changed {
                        if let Some(ref mut l) = logger {
                            let mut off = cfg.telemetry.clone();
                            off.record_video = false;
                            l.set_record_video(&off);
                            l.set_record_video(&cfg.telemetry);
                        }
                    } else if video_toggle_only {
                        if let Some(ref mut l) = logger {
                            l.set_record_video(&cfg.telemetry);
                        }
                    }
                    let curr_rec_state = recording_state(&logger, &cfg);
                    if let Some(msg) = notify_recording_change(prev_rec_state, curr_rec_state) {
                        toast = Some((msg, Instant::now()));
                    }
                    prev_rec_state = curr_rec_state;
                }
            }
        }

        if telemetry_toggle_req.swap(false, Ordering::Relaxed) {
            cfg.telemetry.enabled = !cfg.telemetry.enabled;
            let _ = cfg.save(&config_path);
            config_mtime = std::fs::metadata(&config_path)
                .and_then(|m| m.modified())
                .ok();
            logger = None;
            if cfg.telemetry.enabled {
                logger = huxell_common::logger::TelemetryLogger::start(&cfg.telemetry, &cfg);
            }
            let curr_rec_state = recording_state(&logger, &cfg);
            if let Some(msg) = notify_recording_change(prev_rec_state, curr_rec_state) {
                toast = Some((msg, Instant::now()));
            }
            prev_rec_state = curr_rec_state;
        }

        // Toast expiry
        if let Some((_, t)) = &toast {
            if t.elapsed() >= TOAST_SECS {
                toast = None;
            }
        }

        // Screenshot hotkey: spawn one-shot gpu-screen-recorder, toast on completion
        if screenshot_req.swap(false, Ordering::Relaxed) {
            let fmt = if cfg.capture.screenshot_format.eq_ignore_ascii_case("jpg") {
                "jpg"
            } else {
                "png"
            };
            let dir = expand_tilde(&cfg.capture.screenshot_dir);
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(format!("huxell_{}.{fmt}", capture_timestamp()));
            let target = cfg.capture.effective_output(&cfg.telemetry);
            screenshot_path = Some(path.clone());
            match spawn_screenshot(&target, &path) {
                Some(child) => {
                    screenshot_child = Some(child);
                    toast = Some(("Screenshot capturing...".to_string(), Instant::now()));
                }
                None => {
                    screenshot_path = None;
                    toast = Some(("Screenshot failed".to_string(), Instant::now()));
                }
            }
        }
        // Reap finished screenshot and toast the result
        if let Some(child) = screenshot_child.as_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                screenshot_child = None;
                let name = screenshot_path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let saved = screenshot_path
                    .as_ref()
                    .map(|p| p.exists())
                    .unwrap_or(false);
                screenshot_path = None;
                toast = Some((
                    if saved {
                        format!("Screenshot saved: {name}")
                    } else {
                        "Screenshot failed".to_string()
                    },
                    Instant::now(),
                ));
            }
        }

        // Standalone recording hotkey: video-only capture (no telemetry logging)
        if record_toggle_req.swap(false, Ordering::Relaxed) {
            if standalone_rec.is_some() {
                let name = standalone_rec
                    .as_ref()
                    .and_then(|r| r.output_path().file_name())
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                standalone_rec = None; // Drop sends SIGINT -> MP4 moov finalize
                toast = Some((format!("Recording saved: {name}"), Instant::now()));
            } else if logger.is_some() && cfg.telemetry.record_video {
                toast = Some((
                    "Telemetry video already recording".to_string(),
                    Instant::now(),
                ));
            } else {
                let dir = expand_tilde(&cfg.capture.video_dir);
                let _ = std::fs::create_dir_all(&dir);
                let path = dir.join(format!("huxell_{}.mp4", capture_timestamp()));
                let params = VideoParams::from_capture(&cfg.capture, &cfg.telemetry);
                match GsrRecorder::start_with_params(&params, &path) {
                    Some(rec) => {
                        let name = rec
                            .output_path()
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        standalone_rec = Some(rec);
                        toast = Some((format!("Recording started: {name}"), Instant::now()));
                    }
                    None => {
                        toast = Some(("Recording failed".to_string(), Instant::now()));
                    }
                }
            }
        }

        // Rebuild cached font renderer only if font_size changed
        if cached_renderer
            .as_ref()
            .map_or(true, |r| (r.font_size - cfg.font_size).abs() > 0.05)
        {
            cached_renderer = renderer::Renderer::new(cfg.font_size);
        }

        // Sensor polling (GPU/CPU/RAM/Disk at poll_interval_ms). Telemetry CSV
        // rows are written on this same tick — no extra polls anywhere else.
        if last_sensor_poll.elapsed() >= Duration::from_millis(cfg.poll_interval_ms.max(50)) {
            last_sensor_poll = Instant::now();
            let game_pid = if game_active {
                shm_map.as_ref().map(|m| m.shm().active_pid).unwrap_or(0)
            } else {
                0
            };
            let mut t = telemetry.lock().unwrap();
            t.gpu = gpu.read(game_pid);
            t.cpu = cpu_reader.read().ok();
            t.ram = ram_reader.read().ok();
            t.disk = if logger.is_some() {
                disk_reader.read().ok()
            } else {
                None
            };
            if let Some(lg) = logger.as_mut() {
                lg.poll(&t, game_pid, shm_map.as_ref().map(|m| m.shm()));
            }
        }

        // Frame stats from shared memory (real per-frame deltas).
        // The idle/auto-show check runs every loop (one atomic load); the
        // heavier stats computation is throttled: FPS/frametime text at
        // `frame_stats_interval_ms` (0 = follow `poll_interval_ms`), graph
        // history at `graph_interval_ms`. The C present hot path is untouched.
        {
            let mut t = telemetry.lock().unwrap();
            if shm_map.is_none() {
                shm_map = shm::open_frames_shm();
            }
            match &shm_map {
                Some(map) => {
                    let shm_ref = map.shm();
                    let now = now_ns();
                    let window = 2_000_000_000u64;
                    let idle = huxell_common::frametime::is_idle(shm_ref, now, window);
                    game_active = !idle;
                    let fs_interval = if cfg.frame_stats_interval_ms > 0 {
                        cfg.frame_stats_interval_ms
                    } else {
                        cfg.poll_interval_ms
                    };
                    let fs_due =
                        last_frame_stats.elapsed() >= Duration::from_millis(fs_interval.max(50));
                    let graph_due =
                        last_graph.elapsed() >= Duration::from_millis(cfg.graph_interval_ms.max(50));
                    if idle {
                        t.frames = None;
                        t.pc_latency_ms = 0.0;
                        frametime_history.clear();
                    } else if fs_due || graph_due {
                        if fs_due {
                            last_frame_stats = Instant::now();
                        }
                        if graph_due {
                            last_graph = Instant::now();
                        }
                        let ts = shm_ref.frames_in_window(now, window);
                        let stats = huxell_common::frametime::compute(now, window, &ts);
                        let max_samples = cfg.frametime_graph_samples.max(2);
                        let start = stats.frametimes_ms.len().saturating_sub(max_samples);
                        frametime_history.clear();
                        frametime_history.extend_from_slice(&stats.frametimes_ms[start..]);
                        t.frames = Some(stats);
                        t.pc_latency_ms = shm_ref.pc_latency_ms();
                    }
                }
                None => {
                    game_active = false;
                    t.frames = None;
                    t.pc_latency_ms = 0.0;
                    frametime_history.clear();
                }
            }
        }

        // Visibility decision:
        // - ForcedOn: always visible (even on desktop)
        // - ForcedOff: always hidden
        // - Auto: if auto_show_on_game is true, show only while a game is presenting;
        //         if auto_show_on_game is false, ALWAYS show (desktop + games).
        let want_show = {
            let vis = visibility.lock().unwrap();
            match *vis {
                Visibility::ForcedOn => true,
                Visibility::ForcedOff => false,
                Visibility::Auto => {
                    !cfg.auto_show_on_game
                        || game_active
                        // Toasts and standalone recording must be visible even
                        // when the HUD would otherwise be hidden.
                        || toast.is_some()
                        || standalone_rec.is_some()
                }
            }
        };

        // Pump Wayland events
        wl.pump();

        // Show/hide surface
        let anchor = anchor_for(cfg.position);
        let margins = margins_for(cfg.position, cfg.offset_x, cfg.offset_y);
        if want_show && !shown {
            wl.ensure_surface(anchor, margins);
            shown = true;
            shown_flag.store(true, Ordering::Relaxed);
        } else if !want_show && shown {
            wl.hide();
            shown = false;
            shown_flag.store(false, Ordering::Relaxed);
        }

        // Render + present
        if shown {
            let t = telemetry.lock().unwrap().clone();
            let (metrics_active, video_active) = prev_rec_state;
            let toast_msg = toast.as_ref().map(|(m, _)| m.as_str());
            let plan = layout::LayoutPlan::build(
                &cfg,
                &t,
                metrics_active,
                video_active,
                standalone_rec.is_some(),
                toast_msg,
            );
            if let Some(r) = &cached_renderer {
                let pixmap = r.render(
                    &plan,
                    cfg.background_alpha,
                    cfg.padding,
                    cfg.corner_radius,
                    &frametime_history,
                );
                wl.present(&pixmap, anchor, margins);
            }
        }

        // ~15 Hz refresh when visible (smooth graph, <0.1% CPU), 10 Hz when hidden
        let target = if shown {
            Duration::from_millis(66)
        } else {
            Duration::from_millis(100)
        };
        let spent = frame_start.elapsed();
        if spent < target {
            std::thread::sleep(target - spent);
        }
    }

    // Finalize any in-flight standalone recording (SIGINT -> moov atom)
    drop(standalone_rec);
    notify_recording_change(prev_rec_state, (false, false));
    wl.hide();
    wl.roundtrip();
    eprintln!("huxell: overlay stopped");
}

fn recording_state(
    logger: &Option<huxell_common::logger::TelemetryLogger>,
    cfg: &Config,
) -> (bool, bool) {
    let metrics = logger.is_some();
    let video = metrics && cfg.telemetry.record_video;
    (metrics, video)
}

/// Fire the desktop notification for a recording-state change (skipped while
/// vraxell has plasmashell paused — the in-overlay toast covers that case)
/// and return the toast message for the overlay itself.
fn notify_recording_change(prev: (bool, bool), curr: (bool, bool)) -> Option<String> {
    if prev == curr {
        return None;
    }
    let (pm, pv) = prev;
    let (cm, cv) = curr;

    let m_start = !pm && cm;
    let v_start = !pv && cv;
    if m_start || v_start {
        let (title, body) = match (m_start, v_start) {
            (true, true) => ("HuXell Recording Started", "Metrics CSV & Video recording active"),
            (true, false) => ("HuXell Metrics Started", "Metrics CSV logging active"),
            (false, true) => ("HuXell Video Started", "Video recording active"),
            (false, false) => unreachable!(),
        };
        if !vraxell_active() {
            let _ = std::process::Command::new("notify-send")
                .args(["-a", "HuXell", "-t", "2500", title, body])
                .spawn();
        }
        return Some(title.to_string());
    }

    let m_stop = pm && !cm;
    let v_stop = pv && !cv;
    if m_stop || v_stop {
        let (title, body) = match (m_stop, v_stop) {
            (true, true) => ("HuXell Recording Stopped", "Metrics CSV & Video recording saved"),
            (true, false) => ("HuXell Metrics Stopped", "Metrics CSV logging saved"),
            (false, true) => ("HuXell Video Stopped", "Video recording saved"),
            (false, false) => unreachable!(),
        };
        if !vraxell_active() {
            let _ = std::process::Command::new("notify-send")
                .args(["-a", "HuXell", "-t", "2500", title, body])
                .spawn();
        }
        return Some(title.to_string());
    }
    None
}
