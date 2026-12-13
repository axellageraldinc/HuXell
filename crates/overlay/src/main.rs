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
use huxell_common::{cpu::CpuReader, gpu::GpuReader, ram, shm, Telemetry};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

fn now_ns() -> u64 {
    shm::mono_now_ns()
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

    // Control command thread
    {
        let visibility = Arc::clone(&visibility);
        let shown_flag = Arc::clone(&shown_flag);
        let quit = Arc::clone(&quit);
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
    let mut game_active = false;
    let mut cached_renderer: Option<renderer::Renderer> = renderer::Renderer::new(cfg.font_size);

    let mut wl = match wayland::WaylandState::connect() {
        Some(w) => w,
        None => {
            eprintln!("huxell: no Wayland display, exiting");
            std::process::exit(1);
        }
    };
    let mut shown = false;

    loop {
        if quit.load(Ordering::Relaxed) {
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
                    cfg = new_cfg;
                    if auto_changed {
                        *visibility.lock().unwrap() = Visibility::Auto;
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

        // Sensor polling (GPU/CPU/RAM at poll_interval_ms)
        if last_sensor_poll.elapsed() >= Duration::from_millis(cfg.poll_interval_ms.max(50)) {
            last_sensor_poll = Instant::now();
            let mut t = telemetry.lock().unwrap();
            t.gpu = gpu.read();
            t.cpu = cpu_reader.read().ok();
            t.ram = ram::read().ok();
        }

        // Frame stats from shared memory (real per-frame deltas)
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
                    let ts = shm_ref.frames_in_window(now, window);
                    let stats = huxell_common::frametime::compute(now, window, &ts);
                    let idle = huxell_common::frametime::is_idle(shm_ref, now, 2_000_000_000);
                    game_active = !idle;
                    if idle {
                        t.frames = None;
                        frametime_history.clear();
                    } else {
                        let max_samples = cfg.frametime_graph_samples.max(2);
                        let start = stats.frametimes_ms.len().saturating_sub(max_samples);
                        frametime_history.clear();
                        frametime_history.extend_from_slice(&stats.frametimes_ms[start..]);
                        t.frames = Some(stats);
                    }
                }
                None => {
                    game_active = false;
                    t.frames = None;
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
                Visibility::Auto => !cfg.auto_show_on_game || game_active,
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
            let plan = layout::LayoutPlan::build(&cfg, &t);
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

    wl.hide();
    wl.roundtrip();
    eprintln!("huxell: overlay stopped");
}
