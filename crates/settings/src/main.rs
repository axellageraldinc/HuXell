//! huxell-settings: modern egui configurator for ~/.config/huxell/config.toml.
//! Features live-reloading config, daemon status + Show/Hide controls, visual 3x2
//! anchor grid, and click-to-record global hotkey for KDE Plasma 6.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Margin, RichText, Rounding, Stroke, Vec2};
use huxell_common::config::{Config, MetricEntry, MetricId, Orientation, Position};

const SOCKET_PATH: &str = "/tmp/huxell.sock";
const APP_ICON_RGBA: &[u8] = include_bytes!("../../../assets/huxell-icon-64.rgba");

fn config_path() -> PathBuf {
    let mut p = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let mut h = PathBuf::from(
                std::env::var("HOME").unwrap_or_else(|_| "/home/axell".to_string()),
            );
            h.push(".config");
            h
        });
    p.push("huxell/config.toml");
    p
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DaemonState {
    NotRunning,
    Hidden,
    Shown,
}

fn send_ctl(cmd: &str) -> Option<String> {
    let mut stream = UnixStream::connect(SOCKET_PATH).ok()?;
    stream.set_read_timeout(Some(Duration::from_millis(250))).ok();
    stream.set_write_timeout(Some(Duration::from_millis(250))).ok();
    stream.write_all(format!("{cmd}\n").as_bytes()).ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    Some(line.trim().to_string())
}

fn query_daemon() -> DaemonState {
    match send_ctl("status").as_deref() {
        Some("shown") => DaemonState::Shown,
        Some("hidden") => DaemonState::Hidden,
        _ => DaemonState::NotRunning,
    }
}

fn start_daemon() {
    let ok = std::process::Command::new("systemctl")
        .args(["--user", "start", "huxell.service"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/axell".to_string());
        let bin = Path::new(&home).join(".local/bin/huxell-overlay");
        let _ = std::process::Command::new(bin)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

fn ensure_all_metrics(cfg: &mut Config) {
    for &(id, _) in MetricId::ALL {
        if !cfg.metrics.iter().any(|m| m.id == id) {
            cfg.metrics.push(MetricEntry { id, enabled: false });
        }
    }
}

fn metric_dot_color(id: MetricId) -> Color32 {
    match id {
        MetricId::FpsCurrent
        | MetricId::FpsAvg
        | MetricId::Fps1PercentLow
        | MetricId::FrametimeMs
        | MetricId::FrametimeGraph => Color32::from_rgb(251, 191, 36),
        MetricId::GpuUtil
        | MetricId::GpuCoreClock
        | MetricId::GpuMemClock
        | MetricId::GpuTemp
        | MetricId::GpuPower
        | MetricId::GpuVram => Color32::from_rgb(74, 222, 128),
        MetricId::CpuUtil | MetricId::CpuClocks | MetricId::CpuTemp | MetricId::CpuPower => {
            Color32::from_rgb(96, 165, 250)
        }
        MetricId::RamUsage => Color32::from_rgb(192, 132, 252),
    }
}

fn key_to_kde_name(key: egui::Key) -> Option<&'static str> {
    use egui::Key;
    match key {
        Key::F1 => Some("F1"),
        Key::F2 => Some("F2"),
        Key::F3 => Some("F3"),
        Key::F4 => Some("F4"),
        Key::F5 => Some("F5"),
        Key::F6 => Some("F6"),
        Key::F7 => Some("F7"),
        Key::F8 => Some("F8"),
        Key::F9 => Some("F9"),
        Key::F10 => Some("F10"),
        Key::F11 => Some("F11"),
        Key::F12 => Some("F12"),
        Key::A => Some("A"),
        Key::B => Some("B"),
        Key::C => Some("C"),
        Key::D => Some("D"),
        Key::E => Some("E"),
        Key::F => Some("F"),
        Key::G => Some("G"),
        Key::H => Some("H"),
        Key::I => Some("I"),
        Key::J => Some("J"),
        Key::K => Some("K"),
        Key::L => Some("L"),
        Key::M => Some("M"),
        Key::N => Some("N"),
        Key::O => Some("O"),
        Key::P => Some("P"),
        Key::Q => Some("Q"),
        Key::R => Some("R"),
        Key::S => Some("S"),
        Key::T => Some("T"),
        Key::U => Some("U"),
        Key::V => Some("V"),
        Key::W => Some("W"),
        Key::X => Some("X"),
        Key::Y => Some("Y"),
        Key::Z => Some("Z"),
        Key::Num0 => Some("0"),
        Key::Num1 => Some("1"),
        Key::Num2 => Some("2"),
        Key::Num3 => Some("3"),
        Key::Num4 => Some("4"),
        Key::Num5 => Some("5"),
        Key::Num6 => Some("6"),
        Key::Num7 => Some("7"),
        Key::Num8 => Some("8"),
        Key::Num9 => Some("9"),
        Key::Backslash => Some("\\"),
        Key::Slash => Some("/"),
        Key::Backtick => Some("`"),
        Key::Minus => Some("-"),
        Key::Equals => Some("="),
        Key::OpenBracket => Some("["),
        Key::CloseBracket => Some("]"),
        Key::Semicolon => Some(";"),
        Key::Quote => Some("'"),
        Key::Comma => Some(","),
        Key::Period => Some("."),
        Key::Insert => Some("Ins"),
        Key::Delete => Some("Del"),
        Key::Home => Some("Home"),
        Key::End => Some("End"),
        Key::PageUp => Some("PgUp"),
        Key::PageDown => Some("PgDown"),
        Key::Space => Some("Space"),
        Key::Tab => Some("Tab"),
        _ => None,
    }
}

fn format_kde_shortcut(mods: egui::Modifiers, key: egui::Key) -> Option<String> {
    let key_name = key_to_kde_name(key)?;
    let mut parts = Vec::new();
    if mods.ctrl {
        parts.push("Ctrl");
    }
    if mods.alt {
        parts.push("Alt");
    }
    if mods.shift {
        parts.push("Shift");
    }
    if mods.mac_cmd || mods.command && !mods.ctrl {
        parts.push("Meta");
    }
    parts.push(key_name);
    Some(parts.join("+"))
}

struct SettingsApp {
    cfg: Config,
    path: PathBuf,
    dirty: bool,
    hotkey_dirty: bool,
    recording_hotkey: bool,
    daemon_state: DaemonState,
    last_status_poll: Instant,
    toast: Option<(String, Instant)>,
    logo_tex: Option<egui::TextureHandle>,
}

impl SettingsApp {
    fn load(path: &Path) -> Self {
        let mut cfg = Config::load(path).unwrap_or_default();
        ensure_all_metrics(&mut cfg);
        SettingsApp {
            cfg,
            path: path.to_path_buf(),
            dirty: false,
            hotkey_dirty: false,
            recording_hotkey: false,
            daemon_state: query_daemon(),
            last_status_poll: Instant::now(),
            toast: None,
            logo_tex: None,
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn save(&mut self) {
        if let Err(e) = self.cfg.save(&self.path) {
            self.set_toast(format!("Save failed: {e}"));
        } else {
            self.dirty = false;
            if self.hotkey_dirty {
                self.hotkey_dirty = false;
                apply_kde_shortcut(&self.cfg.hotkey_toggle);
                self.set_toast(format!("Shortcut {} applied", self.cfg.hotkey_toggle));
            }
        }
    }
}

/// Vector-painted Up/Down chevron button (never depends on Unicode font glyphs).
fn arrow_button(ui: &mut egui::Ui, up: bool, enabled: bool) -> bool {
    let size = Vec2::new(22.0, 20.0);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let fill = if !enabled {
        Color32::from_rgb(28, 32, 42)
    } else if resp.is_pointer_button_down_on() {
        Color32::from_rgb(58, 66, 86)
    } else if resp.hovered() {
        Color32::from_rgb(46, 53, 70)
    } else {
        Color32::from_rgb(35, 40, 54)
    };
    let stroke_col = if enabled {
        Color32::from_rgb(210, 218, 232)
    } else {
        Color32::from_rgb(80, 88, 105)
    };
    ui.painter().rect_filled(rect, Rounding::same(5.0), fill);
    let c = rect.center();
    let dx = 4.0_f32;
    let dy = 2.5_f32;
    let pts = if up {
        [
            egui::pos2(c.x - dx, c.y + dy),
            egui::pos2(c.x, c.y - dy),
            egui::pos2(c.x + dx, c.y + dy),
        ]
    } else {
        [
            egui::pos2(c.x - dx, c.y - dy),
            egui::pos2(c.x, c.y + dy),
            egui::pos2(c.x + dx, c.y - dy),
        ]
    };
    ui.painter()
        .line_segment([pts[0], pts[1]], Stroke::new(1.6_f32, stroke_col));
    ui.painter()
        .line_segment([pts[1], pts[2]], Stroke::new(1.6_f32, stroke_col));
    enabled && resp.clicked()
}

fn card_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(Color32::from_rgb(24, 27, 36))
        .stroke(Stroke::new(1.0, Color32::from_rgb(44, 50, 66)))
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::same(14.0))
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Poll daemon status every 800ms
        if self.last_status_poll.elapsed() >= Duration::from_millis(800) {
            self.daemon_state = query_daemon();
            self.last_status_poll = Instant::now();
        }
        ctx.request_repaint_after(Duration::from_millis(500));

        // Capture keystrokes while in "Record Hotkey" mode
        if self.recording_hotkey {
            let mut captured: Option<String> = None;
            let mut cancel = false;
            ctx.input(|i| {
                for ev in &i.events {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = ev
                    {
                        if *key == egui::Key::Escape {
                            cancel = true;
                            break;
                        }
                        if let Some(combo) = format_kde_shortcut(*modifiers, *key) {
                            captured = Some(combo);
                            break;
                        }
                    }
                }
            });
            if cancel {
                self.recording_hotkey = false;
            } else if let Some(combo) = captured {
                self.cfg.hotkey_toggle = combo;
                self.recording_hotkey = false;
                self.dirty = true;
                self.hotkey_dirty = true;
            }
        }

        // Lazily upload the embedded 64x64 HuXell logo texture for the header
        if self.logo_tex.is_none() {
            let img = egui::ColorImage::from_rgba_unmultiplied([64, 64], APP_ICON_RGBA);
            self.logo_tex = Some(ctx.load_texture(
                "huxell-logo",
                img,
                egui::TextureOptions::LINEAR,
            ));
        }

        // Top bar: logo, title, live status pill, Show/Hide button, Reset
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::none()
                    .fill(Color32::from_rgb(18, 21, 28))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(38, 43, 58)))
                    .inner_margin(Margin::symmetric(16.0, 12.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(tex) = &self.logo_tex {
                        ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(26.0)));
                        ui.add_space(4.0);
                    }
                    ui.label(
                        RichText::new("HuXell")
                            .size(20.0)
                            .strong()
                            .color(Color32::from_rgb(240, 244, 250)),
                    );
                    ui.add_space(10.0);

                    let (dot_col, status_txt) = match self.daemon_state {
                        DaemonState::Shown => (Color32::from_rgb(74, 222, 128), "Visible"),
                        DaemonState::Hidden => (Color32::from_rgb(250, 204, 21), "Running (Hidden)"),
                        DaemonState::NotRunning => (Color32::from_rgb(248, 113, 113), "Not Running"),
                    };
                    egui::Frame::none()
                        .fill(Color32::from_rgb(28, 33, 45))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::symmetric(10.0, 4.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::splat(8.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().circle_filled(rect.center(), 4.0, dot_col);
                                ui.label(RichText::new(status_txt).size(12.5).color(dot_col));
                            });
                        });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Reset Defaults").clicked() {
                            self.cfg = Config::default();
                            ensure_all_metrics(&mut self.cfg);
                            self.dirty = true;
                            self.hotkey_dirty = true;
                            self.set_toast("Reset to defaults");
                        }

                        match self.daemon_state {
                            DaemonState::NotRunning => {
                                if ui
                                    .button(
                                        RichText::new("Start Overlay")
                                            .strong()
                                            .color(Color32::from_rgb(134, 239, 172)),
                                    )
                                    .clicked()
                                {
                                    start_daemon();
                                    self.set_toast("Starting HuXell daemon...");
                                }
                            }
                            DaemonState::Hidden => {
                                if ui
                                    .button(
                                        RichText::new("Show Overlay")
                                            .strong()
                                            .color(Color32::from_rgb(134, 239, 172)),
                                    )
                                    .clicked()
                                {
                                    send_ctl("show");
                                    self.daemon_state = DaemonState::Shown;
                                }
                            }
                            DaemonState::Shown => {
                                if ui
                                    .button(
                                        RichText::new("Hide Overlay")
                                            .strong()
                                            .color(Color32::from_rgb(250, 204, 21)),
                                    )
                                    .clicked()
                                {
                                    send_ctl("hide");
                                    self.daemon_state = DaemonState::Hidden;
                                }
                            }
                        }
                    });
                });
            });

        // Bottom toast bar (if active within last 4s)
        if let Some((msg, when)) = &self.toast {
            if when.elapsed() < Duration::from_secs(4) {
                egui::TopBottomPanel::bottom("toast")
                    .frame(
                        egui::Frame::none()
                            .fill(Color32::from_rgb(22, 34, 30))
                            .inner_margin(Margin::symmetric(16.0, 6.0)),
                    )
                    .show(ctx, |ui| {
                        ui.label(
                            RichText::new(msg)
                                .size(12.5)
                                .color(Color32::from_rgb(134, 239, 172)),
                        );
                    });
            }
        }

        // Left sidebar: Metrics toggle & reorder
        egui::SidePanel::left("metrics_panel")
            .resizable(false)
            .exact_width(250.0)
            .frame(
                egui::Frame::none()
                    .fill(Color32::from_rgb(16, 19, 25))
                    .inner_margin(Margin::same(14.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Metrics").size(15.5).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Minimal").clicked() {
                            for m in &mut self.cfg.metrics {
                                m.enabled = matches!(
                                    m.id,
                                    MetricId::FpsCurrent
                                        | MetricId::FrametimeMs
                                        | MetricId::GpuUtil
                                        | MetricId::GpuTemp
                                        | MetricId::CpuUtil
                                        | MetricId::CpuTemp
                                        | MetricId::RamUsage
                                );
                            }
                            self.dirty = true;
                        }
                        if ui.small_button("All").clicked() {
                            for m in &mut self.cfg.metrics {
                                m.enabled = true;
                            }
                            self.dirty = true;
                        }
                    });
                });
                ui.label(
                    RichText::new("Toggle metrics and reorder display")
                        .size(11.5)
                        .color(Color32::from_rgb(135, 145, 165)),
                );
                ui.add_space(8.0);

                egui::ScrollArea::vertical().show(ui, |ui| {
                    let len = self.cfg.metrics.len();
                    let mut swap: Option<(usize, usize)> = None;
                    for i in 0..len {
                        let id = self.cfg.metrics[i].id;
                        let dot_col = metric_dot_color(id);
                        egui::Frame::none()
                            .fill(Color32::from_rgb(24, 27, 36))
                            .rounding(Rounding::same(6.0))
                            .inner_margin(Margin::symmetric(8.0, 5.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (rect, _) = ui.allocate_exact_size(
                                        Vec2::splat(7.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().circle_filled(rect.center(), 3.5, dot_col);
                                    if ui
                                        .checkbox(&mut self.cfg.metrics[i].enabled, id.label())
                                        .changed()
                                    {
                                        self.dirty = true;
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let down = arrow_button(ui, false, i + 1 < len);
                                            let up = arrow_button(ui, true, i > 0);
                                            if up {
                                                swap = Some((i - 1, i));
                                            } else if down {
                                                swap = Some((i, i + 1));
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(4.0);
                    }
                    if let Some((a, b)) = swap {
                        self.cfg.metrics.swap(a, b);
                        self.dirty = true;
                    }
                });
            });

        // Main right area: Layout, Appearance, Behavior & Hotkey cards
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(Color32::from_rgb(14, 16, 22))
                    .inner_margin(Margin::same(16.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    // --- LAYOUT CARD ---
                    card_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("Layout & Position").size(15.0).strong());
                        ui.add_space(10.0);

                        // Orientation segmented buttons
                        ui.horizontal(|ui| {
                            ui.label("Orientation");
                            ui.add_space(12.0);
                            if ui
                                .selectable_label(
                                    self.cfg.orientation == Orientation::Horizontal,
                                    "  Horizontal Bar  ",
                                )
                                .clicked()
                            {
                                self.cfg.orientation = Orientation::Horizontal;
                                self.dirty = true;
                            }
                            if ui
                                .selectable_label(
                                    self.cfg.orientation == Orientation::Vertical,
                                    "  Vertical Stack  ",
                                )
                                .clicked()
                            {
                                self.cfg.orientation = Orientation::Vertical;
                                self.dirty = true;
                            }
                        });

                        ui.add_space(10.0);
                        ui.label("Screen Position");
                        ui.add_space(4.0);

                        // Visual 3x2 anchor grid
                        let rows = [
                            [
                                (Position::TopLeft, "Top Left"),
                                (Position::TopCenter, "Top Center"),
                                (Position::TopRight, "Top Right"),
                            ],
                            [
                                (Position::BottomLeft, "Bottom Left"),
                                (Position::BottomCenter, "Bottom Center"),
                                (Position::BottomRight, "Bottom Right"),
                            ],
                        ];
                        let btn_w = ((ui.available_width() - 16.0) / 3.0).max(90.0);
                        for row in rows {
                            ui.horizontal(|ui| {
                                for (pos, label) in row {
                                    let selected = self.cfg.position == pos;
                                    let btn = egui::Button::new(
                                        RichText::new(label).color(if selected {
                                            Color32::from_rgb(14, 17, 23)
                                        } else {
                                            Color32::from_rgb(220, 226, 236)
                                        }),
                                    )
                                    .fill(if selected {
                                        Color32::from_rgb(74, 222, 128)
                                    } else {
                                        Color32::from_rgb(33, 38, 52)
                                    })
                                    .min_size(Vec2::new(btn_w, 30.0));
                                    if ui.add(btn).clicked() {
                                        self.cfg.position = pos;
                                        self.dirty = true;
                                    }
                                }
                            });
                            ui.add_space(4.0);
                        }

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.label("Offset X");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut self.cfg.offset_x)
                                        .range(-1000..=1000)
                                        .suffix(" px"),
                                )
                                .changed()
                            {
                                self.dirty = true;
                            }
                            ui.add_space(18.0);
                            ui.label("Offset Y");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut self.cfg.offset_y)
                                        .range(-1000..=1000)
                                        .suffix(" px"),
                                )
                                .changed()
                            {
                                self.dirty = true;
                            }
                        });
                    });

                    ui.add_space(12.0);

                    // --- APPEARANCE CARD ---
                    card_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("Appearance").size(15.0).strong());
                        ui.add_space(10.0);

                        egui::Grid::new("appearance_grid")
                            .num_columns(2)
                            .spacing([14.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("Opacity");
                                let mut pct = (self.cfg.background_alpha * 100.0).round();
                                if ui
                                    .add(
                                        egui::Slider::new(&mut pct, 0.0..=100.0)
                                            .suffix("%")
                                            .max_decimals(0),
                                    )
                                    .changed()
                                {
                                    self.cfg.background_alpha = (pct / 100.0).clamp(0.0, 1.0);
                                    self.dirty = true;
                                }
                                ui.end_row();

                                ui.label("Font Size");
                                if ui
                                    .add(
                                        egui::Slider::new(&mut self.cfg.font_size, 10.0..=28.0)
                                            .suffix(" px")
                                            .max_decimals(0),
                                    )
                                    .changed()
                                {
                                    self.dirty = true;
                                }
                                ui.end_row();

                                ui.label("Padding");
                                if ui
                                    .add(
                                        egui::Slider::new(&mut self.cfg.padding, 2.0..=22.0)
                                            .suffix(" px")
                                            .max_decimals(0),
                                    )
                                    .changed()
                                {
                                    self.dirty = true;
                                }
                                ui.end_row();

                                ui.label("Corner Radius");
                                if ui
                                    .add(
                                        egui::Slider::new(&mut self.cfg.corner_radius, 0.0..=16.0)
                                            .suffix(" px")
                                            .max_decimals(0),
                                    )
                                    .changed()
                                {
                                    self.dirty = true;
                                }
                                ui.end_row();
                            });
                    });

                    ui.add_space(12.0);

                    // --- BEHAVIOR & HOTKEY CARD ---
                    card_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("Behavior & Hotkey").size(15.0).strong());
                        ui.add_space(10.0);

                        if ui
                            .checkbox(
                                &mut self.cfg.auto_show_on_game,
                                "Auto-hide on desktop (show automatically when a game runs)",
                            )
                            .changed()
                        {
                            self.dirty = true;
                        }
                        ui.label(
                            RichText::new(
                                "Uncheck to keep the overlay visible on your desktop too.",
                            )
                            .size(11.5)
                            .color(Color32::from_rgb(135, 145, 165)),
                        );

                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.label("Toggle Hotkey:");
                            ui.add_space(8.0);

                            // Keycap badge
                            egui::Frame::none()
                                .fill(Color32::from_rgb(35, 41, 56))
                                .stroke(Stroke::new(
                                    1.0,
                                    if self.recording_hotkey {
                                        Color32::from_rgb(74, 222, 128)
                                    } else {
                                        Color32::from_rgb(68, 77, 98)
                                    },
                                ))
                                .rounding(Rounding::same(6.0))
                                .inner_margin(Margin::symmetric(12.0, 5.0))
                                .show(ui, |ui| {
                                    let text = if self.recording_hotkey {
                                        RichText::new("Press any key combo… (Esc to cancel)")
                                            .color(Color32::from_rgb(134, 239, 172))
                                            .strong()
                                    } else {
                                        RichText::new(&self.cfg.hotkey_toggle)
                                            .monospace()
                                            .strong()
                                            .color(Color32::WHITE)
                                    };
                                    ui.label(text);
                                });

                            ui.add_space(6.0);
                            let btn_label = if self.recording_hotkey {
                                "Cancel"
                            } else {
                                "Record Hotkey"
                            };
                            if ui.button(btn_label).clicked() {
                                self.recording_hotkey = !self.recording_hotkey;
                            }
                        });

                        ui.add_space(12.0);
                        egui::Grid::new("timing_grid")
                            .num_columns(2)
                            .spacing([14.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("Sensor Poll Rate");
                                if ui
                                    .add(
                                        egui::Slider::new(&mut self.cfg.poll_interval_ms, 100..=1000)
                                            .suffix(" ms"),
                                    )
                                    .changed()
                                {
                                    self.dirty = true;
                                }
                                ui.end_row();

                                ui.label("Graph History");
                                if ui
                                    .add(
                                        egui::Slider::new(
                                            &mut self.cfg.frametime_graph_samples,
                                            30..=300,
                                        )
                                        .suffix(" frames"),
                                    )
                                    .changed()
                                {
                                    self.dirty = true;
                                }
                                ui.end_row();

                                ui.label("Graph Refresh Rate");
                                if ui
                                    .add(
                                        egui::Slider::new(
                                            &mut self.cfg.graph_interval_ms,
                                            16..=2000,
                                        )
                                        .suffix(" ms"),
                                    )
                                    .changed()
                                {
                                    self.dirty = true;
                                }
                                ui.end_row();

                                ui.label("FPS Text Rate");
                                if ui
                                    .add(
                                        egui::Slider::new(
                                            &mut self.cfg.frame_stats_interval_ms,
                                            0..=2000,
                                        )
                                        .suffix(" ms (0 = poll rate)"),
                                    )
                                    .changed()
                                {
                                    self.dirty = true;
                                }
                                ui.end_row();

                                ui.label("Telemetry CSV");
                                ui.horizontal(|ui| {
                                    if ui
                                        .checkbox(
                                            &mut self.cfg.telemetry.enabled,
                                            "Log session telemetry",
                                        )
                                        .changed()
                                    {
                                        self.dirty = true;
                                    }
                                    if ui
                                        .button("Open Folder")
                                        .on_hover_text("Open telemetry & video output folder")
                                        .clicked()
                                    {
                                        open_telemetry_folder(&self.cfg.telemetry.path);
                                    }
                                });
                                ui.end_row();

                                ui.label("Record Video (GSR)");
                                ui.add_enabled_ui(self.cfg.telemetry.enabled, |ui| {
                                    if ui
                                        .checkbox(
                                            &mut self.cfg.telemetry.record_video,
                                            "Record session video (requires Telemetry CSV)",
                                        )
                                        .changed()
                                    {
                                        self.dirty = true;
                                    }
                                });
                                ui.end_row();
                            });
                    });
                });
            });

        if self.dirty {
            self.save();
        }
    }
}

/// Resolve the telemetry output directory (expanding `~` to `$HOME`, defaulting to
/// `~/.local/state/huxell`), ensure it exists, and open it with `xdg-open` non-blocking.
fn open_telemetry_folder(configured_path: &str) {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/axell".to_string());
    let raw = configured_path.trim();
    let dir = if raw.is_empty() {
        format!("{home}/.local/state/huxell")
    } else if raw == "~" {
        home
    } else if let Some(rest) = raw.strip_prefix("~/") {
        format!("{home}/{rest}")
    } else {
        raw.to_string()
    };
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
}

/// Register the KDE Plasma 6 global toggle shortcut via KWin script + systemd oneshot.
/// Uses `callDBus` to trigger `huxell-toggle.service` (the working KWin 6 API).
fn apply_kde_shortcut(hotkey: &str) {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/axell".to_string());
    let script_root = Path::new(&home).join(".local/share/kwin/scripts/huxelltoggle");
    let code_dir = script_root.join("contents/code");
    let _ = std::fs::create_dir_all(&code_dir);

    let metadata = r#"{
    "KPackageStructure": "KWin/Script",
    "KPlugin": {
        "Authors": [{ "Name": "HuXell" }],
        "Description": "Global hotkey to toggle HuXell overlay",
        "Id": "huxelltoggle",
        "Name": "HuXell Toggle",
        "Version": "1.0"
    },
    "X-Plasma-API": "javascript",
    "X-Plasma-MainScript": "code/main.js"
}
"#;
    let _ = std::fs::write(script_root.join("metadata.json"), metadata);

    // Escape backslash for JS string literal (e.g. Alt+\)
    let js_hotkey = hotkey.replace('\\', "\\\\").replace('"', "\\\"");
    let js = format!(
        "registerShortcut(\"Toggle HuXell\", \"Toggle HuXell overlay\", \"{js_hotkey}\", function() {{\n\
         \x20   callDBus(\"org.freedesktop.systemd1\", \"/org/freedesktop/systemd1\",\n\
         \x20            \"org.freedesktop.systemd1.Manager\", \"StartUnit\",\n\
         \x20            \"huxell-toggle.service\", \"replace\");\n\
         }});\n"
    );
    let main_js = code_dir.join("main.js");
    if let Err(e) = std::fs::write(&main_js, js) {
        eprintln!("huxell-settings: script write failed: {e}");
        return;
    }

    // Enable plugin in kwinrc so it persists across reboots
    let _ = std::process::Command::new("kwriteconfig6")
        .args([
            "--file",
            "kwinrc",
            "--group",
            "Plugins",
            "--key",
            "huxelltoggleEnabled",
            "true",
        ])
        .status();

    // Unload old script and unregister the old in-memory KGlobalAccel binding so KWin
    // registers the new hotkey immediately (without needing logout/re-login).
    let _ = std::process::Command::new("qdbus6")
        .args([
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting.unloadScript",
            "huxelltoggle",
        ])
        .status();
    let _ = std::process::Command::new("qdbus6")
        .args([
            "org.kde.kglobalaccel",
            "/kglobalaccel",
            "org.kde.KGlobalAccel.unregister",
            "kwin",
            "Toggle HuXell",
        ])
        .status();
    let _ = std::process::Command::new("qdbus6")
        .args([
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting.loadScript",
            &main_js.to_string_lossy(),
            "huxelltoggle",
        ])
        .status();
    let _ = std::process::Command::new("qdbus6")
        .args(["org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting.start"])
        .status();
}

fn configure_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_rounding = Rounding::same(10.0);
    visuals.widgets.noninteractive.rounding = Rounding::same(6.0);
    visuals.widgets.inactive.rounding = Rounding::same(6.0);
    visuals.widgets.hovered.rounding = Rounding::same(6.0);
    visuals.widgets.active.rounding = Rounding::same(6.0);
    visuals.selection.bg_fill = Color32::from_rgb(52, 168, 96);
    visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(134, 239, 172));
    ctx.set_visuals(visuals);
}

fn main() -> eframe::Result {
    let path = config_path();
    let app = SettingsApp::load(&path);
    let icon = egui::IconData {
        rgba: APP_ICON_RGBA.to_vec(),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("huxell-settings")
            .with_inner_size([740.0, 620.0])
            .with_min_inner_size([640.0, 520.0])
            .with_icon(icon)
            .with_title("HuXell Settings"),
        ..Default::default()
    };
    eframe::run_native(
        "HuXell Settings",
        options,
        Box::new(move |cc| {
            configure_visuals(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
