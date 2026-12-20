//! huxell-settings: minimal, clean configuration UI for HuXell.

use eframe::egui::{self, Color32, Margin, RichText, Rounding, Stroke, Vec2};
use huxell_common::config::{Config, MetricEntry, MetricId, Orientation, Position};
use huxell_common::gpu::{read_vram_page, ProcKind, VramPage};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SOCKET_PATH: &str = "/tmp/huxell.sock";
const APP_ICON_RGBA: &[u8] = include_bytes!("../../../assets/huxell-icon-64.rgba");

fn detect_connected_outputs() -> Vec<String> {
    let mut outputs = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("card") || !name.contains('-') {
                continue;
            }
            if let Ok(status) = std::fs::read_to_string(entry.path().join("status")) {
                if status.trim() == "connected" {
                    if let Some((_, output)) = name.split_once('-') {
                        outputs.push(output.to_string());
                    }
                }
            }
        }
    }
    outputs.sort();
    outputs.dedup();
    outputs
}

fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

fn arrow_button(ui: &mut egui::Ui, enabled: bool, up: bool) -> egui::Response {
    let resp = ui.add_enabled(enabled, egui::Button::new("").min_size(Vec2::new(26.0, 22.0)));
    let c = resp.rect.center();
    let color = if enabled { TEXT_PRIMARY } else { TEXT_MUTED };
    let dx = 4.0;
    let dy = 3.0;
    let pts = if up {
        vec![
            egui::pos2(c.x, c.y - dy),
            egui::pos2(c.x - dx, c.y + dy),
            egui::pos2(c.x + dx, c.y + dy),
        ]
    } else {
        vec![
            egui::pos2(c.x - dx, c.y - dy),
            egui::pos2(c.x + dx, c.y - dy),
            egui::pos2(c.x, c.y + dy),
        ]
    };
    ui.painter().add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    resp
}

// Calm neutral dark palette + one muted slate-blue accent
const BG_MAIN: Color32 = Color32::from_rgb(20, 21, 24);
const BG_SURFACE: Color32 = Color32::from_rgb(27, 29, 34);
const BG_ELEVATED: Color32 = Color32::from_rgb(35, 38, 45);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(43, 47, 56);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(230, 232, 236);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(154, 160, 172);
const TEXT_MUTED: Color32 = Color32::from_rgb(107, 114, 128);
const ACCENT: Color32 = Color32::from_rgb(91, 141, 239);
const ACCENT_SOFT: Color32 = Color32::from_rgb(38, 52, 78);
const STATUS_OK: Color32 = Color32::from_rgb(94, 179, 134);
const STATUS_REC: Color32 = Color32::from_rgb(214, 98, 98);

fn config_path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            PathBuf::from(home).join(".config")
        });
    base.join("huxell").join("config.toml")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DaemonState {
    Stopped,
    Shown,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overlay,
    Metrics,
    Vram,
    Recording,
    Hotkeys,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyTarget {
    Overlay,
    Telemetry,
    Screenshot,
    Recording,
}

/// Which config field a folder picker is filling in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderField {
    Screenshot,
    Video,
    Telemetry,
}

/// A running native folder chooser (spawned async so the UI never blocks).
struct FolderPicker {
    field: FolderField,
    child: std::process::Child,
}

fn send_ctl(cmd: &str) -> Option<String> {
    let mut s = UnixStream::connect(SOCKET_PATH).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(200))).ok();
    s.write_all(format!("{cmd}\n").as_bytes()).ok()?;
    let mut reader = BufReader::new(s);
    let mut line = String::new();
    let _ = reader.read_line(&mut line);
    Some(line.trim().to_string())
}

fn query_daemon() -> DaemonState {
    match send_ctl("status").as_deref() {
        Some("shown") => DaemonState::Shown,
        Some("hidden") => DaemonState::Hidden,
        _ => DaemonState::Stopped,
    }
}

fn start_daemon() {
    let status = std::process::Command::new("systemctl")
        .args(["--user", "start", "huxell.service"])
        .status();
    if status.map(|s| s.success()).unwrap_or(false) {
        return;
    }
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("huxell")))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("huxell"));
    let _ = std::process::Command::new(exe).spawn();
}

fn ensure_all_metrics(cfg: &mut Config) {
    for (id, _) in MetricId::ALL {
        if !cfg.metrics.iter().any(|m| m.id == *id) {
            cfg.metrics.push(MetricEntry {
                id: *id,
                enabled: false,
            });
        }
    }
}

fn key_to_kde_name(key: egui::Key) -> Option<&'static str> {
    use egui::Key;
    Some(match key {
        Key::A => "A",
        Key::B => "B",
        Key::C => "C",
        Key::D => "D",
        Key::E => "E",
        Key::F => "F",
        Key::G => "G",
        Key::H => "H",
        Key::I => "I",
        Key::J => "J",
        Key::K => "K",
        Key::L => "L",
        Key::M => "M",
        Key::N => "N",
        Key::O => "O",
        Key::P => "P",
        Key::Q => "Q",
        Key::R => "R",
        Key::S => "S",
        Key::T => "T",
        Key::U => "U",
        Key::V => "V",
        Key::W => "W",
        Key::X => "X",
        Key::Y => "Y",
        Key::Z => "Z",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        Key::Space => "Space",
        Key::Tab => "Tab",
        Key::Enter => "Return",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Insert => "Insert",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::Minus => "-",
        Key::Plus => "+",
        Key::Equals => "=",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Backslash => "\\",
        Key::Semicolon => ";",
        Key::Quote => "'",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Slash => "/",
        Key::Backtick => "`",
        _ => return None,
    })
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
    if mods.command || mods.mac_cmd {
        parts.push("Meta");
    }
    parts.push(key_name);
    Some(parts.join("+"))
}

struct SettingsApp {
    cfg: Config,
    path: PathBuf,
    tab: Tab,
    dirty: bool,
    overlay_hotkey_dirty: bool,
    telemetry_hotkey_dirty: bool,
    screenshot_hotkey_dirty: bool,
    recording_hotkey_dirty: bool,
    recording_hotkey: Option<HotkeyTarget>,
    daemon_state: DaemonState,
    last_status_poll: Instant,
    vram: Option<VramPage>,
    last_vram_refresh: Instant,
    toast: Option<(String, Instant)>,
    available_outputs: Vec<String>,
    folder_picker: Option<FolderPicker>,
}

impl SettingsApp {
    fn load(path: &Path) -> Self {
        let mut cfg = Config::load(path).unwrap_or_default();
        ensure_all_metrics(&mut cfg);
        SettingsApp {
            cfg,
            path: path.to_path_buf(),
            tab: Tab::Overlay,
            dirty: false,
            overlay_hotkey_dirty: false,
            telemetry_hotkey_dirty: false,
            screenshot_hotkey_dirty: false,
            recording_hotkey_dirty: false,
            recording_hotkey: None,
            daemon_state: query_daemon(),
            last_status_poll: Instant::now(),
            vram: None,
            last_vram_refresh: Instant::now(),
            toast: None,
            available_outputs: detect_connected_outputs(),
            folder_picker: None,
        }
    }

    fn refresh_vram(&mut self) {
        self.vram = read_vram_page();
        self.last_vram_refresh = Instant::now();
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    /// Spawn a native folder chooser (async — the UI thread keeps running).
    fn browse_folder(&mut self, field: FolderField) {
        if self.folder_picker.is_some() {
            self.set_toast("A folder chooser is already open");
            return;
        }
        let current = match field {
            FolderField::Screenshot => self.cfg.capture.screenshot_dir.clone(),
            FolderField::Video => self.cfg.capture.video_dir.clone(),
            FolderField::Telemetry => self.cfg.telemetry.path.clone(),
        };
        let start = start_dir_for(&current);
        match spawn_folder_dialog(&start) {
            Some(child) => {
                self.folder_picker = Some(FolderPicker { field, child });
            }
            None => {
                self.set_toast("No folder chooser available (install kdialog or zenity)");
            }
        }
    }

    /// Check a running folder chooser and apply the chosen path when it closes.
    fn poll_folder_picker(&mut self) {
        let Some(picker) = &mut self.folder_picker else {
            return;
        };
        let Ok(Some(status)) = picker.child.try_wait() else {
            return;
        };
        let picker = self.folder_picker.take().unwrap();
        if !status.success() {
            return; // cancelled
        }
        let Ok(output) = picker.child.wait_with_output() else {
            return;
        };
        let Ok(text) = String::from_utf8(output.stdout) else {
            return;
        };
        let path = text.trim().to_string();
        if path.is_empty() {
            return;
        }
        match picker.field {
            FolderField::Screenshot => self.cfg.capture.screenshot_dir = path.clone(),
            FolderField::Video => self.cfg.capture.video_dir = path.clone(),
            FolderField::Telemetry => self.cfg.telemetry.path = path.clone(),
        }
        self.dirty = true;
        self.save_config();
        self.set_toast(format!("Folder set: {path}"));
    }

    fn save_config(&mut self) {
        if let Err(e) = self.cfg.save(&self.path) {
            self.set_toast(format!("Save failed: {e}"));
            return;
        }
        self.dirty = false;
        if self.overlay_hotkey_dirty {
            apply_kde_shortcut(
                "huxelltoggle",
                "HuXell Toggle",
                "Global hotkey to toggle HuXell overlay",
                "Toggle HuXell",
                "huxell-toggle.service",
                &self.cfg.hotkey_toggle,
            );
            self.overlay_hotkey_dirty = false;
        }
        if self.telemetry_hotkey_dirty {
            apply_kde_shortcut(
                "huxelltelemetry",
                "HuXell Telemetry Toggle",
                "Global hotkey to toggle HuXell telemetry recording",
                "Toggle HuXell Telemetry",
                "huxell-telemetry-toggle.service",
                &self.cfg.hotkey_telemetry,
            );
            self.telemetry_hotkey_dirty = false;
        }
        if self.screenshot_hotkey_dirty {
            apply_kde_shortcut(
                "huxellscreenshot",
                "HuXell Screenshot",
                "Global hotkey to take a HuXell screenshot",
                "Take HuXell Screenshot",
                "huxell-screenshot.service",
                &self.cfg.hotkey_screenshot,
            );
            self.screenshot_hotkey_dirty = false;
        }
        if self.recording_hotkey_dirty {
            apply_kde_shortcut(
                "huxellrecording",
                "HuXell Recording Toggle",
                "Global hotkey to start or stop standalone HuXell recording",
                "Toggle HuXell Recording",
                "huxell-recording-toggle.service",
                &self.cfg.hotkey_recording,
            );
            self.recording_hotkey_dirty = false;
        }
        self.set_toast("Saved");
    }
}

fn card_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(BG_SURFACE)
        .rounding(Rounding::same(8.0))
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .inner_margin(Margin::same(16.0))
}

fn section_title(ui: &mut egui::Ui, title: &str, subtitle: Option<&str>) {
    ui.label(RichText::new(title).size(15.0).strong().color(TEXT_PRIMARY));
    if let Some(sub) = subtitle {
        ui.label(RichText::new(sub).size(12.0).color(TEXT_SECONDARY));
    }
    ui.add_space(10.0);
}

fn segmented_choice<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    egui::Frame::none()
        .fill(BG_MAIN)
        .rounding(Rounding::same(6.0))
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .inner_margin(Margin::same(3.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (val, label) in options {
                    let selected = *current == *val;
                    let fill = if selected { ACCENT_SOFT } else { Color32::TRANSPARENT };
                    let stroke = if selected {
                        Stroke::new(1.0_f32, ACCENT)
                    } else {
                        Stroke::NONE
                    };
                    let text_col = if selected { TEXT_PRIMARY } else { TEXT_SECONDARY };
                    let btn = egui::Button::new(RichText::new(*label).size(12.5).color(text_col))
                        .fill(fill)
                        .stroke(stroke)
                        .rounding(Rounding::same(4.0))
                        .min_size(Vec2::new(0.0, 28.0));
                    if ui.add(btn).clicked() && !selected {
                        *current = *val;
                        changed = true;
                    }
                }
            });
        });
    changed
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.last_status_poll.elapsed() > Duration::from_secs(2) {
            self.daemon_state = query_daemon();
            self.last_status_poll = Instant::now();
        }
        // Live VRAM page: refresh every 2 s while the VRAM tab is open.
        if self.tab == Tab::Vram && self.last_vram_refresh.elapsed() >= Duration::from_secs(2) {
            self.refresh_vram();
        }
        if let Some((_, t)) = self.toast {
            if t.elapsed() > Duration::from_secs(3) {
                self.toast = None;
            }
        }

        // Poll a running native folder chooser (non-blocking)
        self.poll_folder_picker();

        // Capture hotkey press when listening
        if let Some(target) = self.recording_hotkey {
            let captured = ctx.input(|i| {
                for ev in &i.events {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = ev
                    {
                        if *key == egui::Key::Escape {
                            return Some(None);
                        }
                        if let Some(s) = format_kde_shortcut(*modifiers, *key) {
                            return Some(Some(s));
                        }
                    }
                }
                None
            });
            if let Some(result) = captured {
                if let Some(s) = result {
                    match target {
                        HotkeyTarget::Overlay => {
                            self.cfg.hotkey_toggle = s;
                            self.overlay_hotkey_dirty = true;
                        }
                        HotkeyTarget::Telemetry => {
                            self.cfg.hotkey_telemetry = s;
                            self.telemetry_hotkey_dirty = true;
                        }
                        HotkeyTarget::Screenshot => {
                            self.cfg.hotkey_screenshot = s;
                            self.screenshot_hotkey_dirty = true;
                        }
                        HotkeyTarget::Recording => {
                            self.cfg.hotkey_recording = s;
                            self.recording_hotkey_dirty = true;
                        }
                    }
                    self.dirty = true;
                }
                self.recording_hotkey = None;
            }
        }

        // Left Sidebar
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(180.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(12.0, 16.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("HuXell").size(18.0).strong().color(TEXT_PRIMARY));
                    ui.label(
                        RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );
                });
                ui.label(RichText::new("Overlay & Telemetry").size(11.5).color(TEXT_MUTED));
                ui.add_space(18.0);

                let nav_items = [
                    (Tab::Overlay, "Overlay"),
                    (Tab::Metrics, "Metrics"),
                    (Tab::Vram, "VRAM"),
                    (Tab::Recording, "Recording"),
                    (Tab::Hotkeys, "Hotkeys"),
                ];

                for (tab, label) in nav_items {
                    let selected = self.tab == tab;
                    let fill = if selected { ACCENT_SOFT } else { Color32::TRANSPARENT };
                    let stroke = if selected {
                        Stroke::new(1.0_f32, ACCENT)
                    } else {
                        Stroke::NONE
                    };
                    let text_col = if selected { TEXT_PRIMARY } else { TEXT_SECONDARY };
                    let btn = egui::Button::new(RichText::new(label).size(13.5).color(text_col))
                        .fill(fill)
                        .stroke(stroke)
                        .rounding(Rounding::same(6.0))
                        .min_size(Vec2::new(ui.available_width(), 34.0));
                    if ui.add(btn).clicked() {
                        self.tab = tab;
                        if tab == Tab::Vram {
                            self.refresh_vram();
                        }
                    }
                    ui.add_space(4.0);
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.add_space(4.0);
                    match self.daemon_state {
                        DaemonState::Stopped => {
                            if ui
                                .add(
                                    egui::Button::new("Start Overlay")
                                        .min_size(Vec2::new(ui.available_width(), 30.0)),
                                )
                                .clicked()
                            {
                                start_daemon();
                                std::thread::sleep(Duration::from_millis(250));
                                self.daemon_state = query_daemon();
                            }
                            ui.add_space(6.0);
                            ui.label(RichText::new("Overlay: Stopped").size(11.5).color(TEXT_MUTED));
                        }
                        DaemonState::Shown | DaemonState::Hidden => {
                            let label = if self.daemon_state == DaemonState::Shown {
                                "Overlay: Visible"
                            } else {
                                "Overlay: Hidden"
                            };
                            ui.horizontal(|ui| {
                                status_dot(ui, STATUS_OK);
                                ui.label(RichText::new(label).size(11.5).color(TEXT_SECONDARY));
                            });
                        }
                    }
                });
            });

        // Bottom Bar (Save / Status)
        egui::TopBottomPanel::bottom("footer")
            .frame(
                egui::Frame::none()
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(20.0, 10.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some((msg, _)) = &self.toast {
                        ui.label(RichText::new(msg).size(12.5).color(STATUS_OK));
                    } else if self.dirty {
                        ui.label(
                            RichText::new("Unsaved changes")
                                .size(12.5)
                                .color(TEXT_SECONDARY),
                        );
                    } else {
                        ui.label(RichText::new("Up to date").size(12.5).color(TEXT_MUTED));
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let save_btn = egui::Button::new(
                            RichText::new("Save & Apply")
                                .size(13.0)
                                .color(Color32::WHITE),
                        )
                        .fill(if self.dirty { ACCENT } else { BG_ELEVATED })
                        .rounding(Rounding::same(6.0))
                        .min_size(Vec2::new(110.0, 32.0));

                        if ui.add_enabled(self.dirty, save_btn).clicked() {
                            self.save_config();
                        }
                    });
                });
            });

        // Main Content
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG_MAIN)
                    .inner_margin(Margin::symmetric(24.0, 20.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    match self.tab {
                        Tab::Overlay => self.ui_overlay(ui),
                        Tab::Metrics => self.ui_metrics(ui),
                        Tab::Vram => self.ui_vram(ui),
                        Tab::Recording => self.ui_recording(ui),
                        Tab::Hotkeys => self.ui_hotkeys(ui),
                    }
                });
            });
    }
}

impl SettingsApp {
    fn ui_overlay(&mut self, ui: &mut egui::Ui) {
        card_frame().show(ui, |ui| {
            section_title(ui, "Visibility & Layout", Some("Control when and where the overlay appears."));

            ui.horizontal(|ui| {
                ui.label("Auto-show in games");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.checkbox(&mut self.cfg.auto_show_on_game, "").changed() {
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.label("Orientation");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if segmented_choice(
                        ui,
                        &mut self.cfg.orientation,
                        &[
                            (Orientation::Horizontal, "Horizontal"),
                            (Orientation::Vertical, "Vertical"),
                        ],
                    ) {
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.label("Corner");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_source("corner_combo")
                        .selected_text(format!("{:?}", self.cfg.position))
                        .show_ui(ui, |ui| {
                            for c in [
                                Position::TopLeft,
                                Position::TopRight,
                                Position::BottomLeft,
                                Position::BottomRight,
                            ] {
                                if ui
                                    .selectable_value(&mut self.cfg.position, c, format!("{c:?}"))
                                    .changed()
                                {
                                    self.dirty = true;
                                }
                            }
                        });
                });
            });
        });

        ui.add_space(14.0);

        card_frame().show(ui, |ui| {
            section_title(ui, "Appearance", Some("Adjust text size, spacing, and background."));

            ui.horizontal(|ui| {
                ui.label("Font size");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Slider::new(&mut self.cfg.font_size, 11.0..=26.0).step_by(1.0))
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Background opacity");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Slider::new(&mut self.cfg.background_alpha, 0.0..=1.0).step_by(0.05))
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
            });
        });
    }

    fn ui_metrics(&mut self, ui: &mut egui::Ui) {
        card_frame().show(ui, |ui| {
            section_title(
                ui,
                "Overlay Metrics",
                Some("Enable or reorder the metrics shown on the HUD."),
            );

            let len = self.cfg.metrics.len();
            let mut swap_idx: Option<(usize, usize)> = None;

            for i in 0..len {
                let id = self.cfg.metrics[i].id;
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut self.cfg.metrics[i].enabled, id.label()).changed() {
                        self.dirty = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if arrow_button(ui, i + 1 < len, false).clicked() {
                            swap_idx = Some((i, i + 1));
                        }
                        if arrow_button(ui, i > 0, true).clicked() {
                            swap_idx = Some((i, i - 1));
                        }
                    });
                });
                if i + 1 < len {
                    ui.add_space(4.0);
                }
            }

            if let Some((a, b)) = swap_idx {
                self.cfg.metrics.swap(a, b);
                self.dirty = true;
            }
        });

        ui.add_space(14.0);
        card_frame().show(ui, |ui| {
            section_title(
                ui,
                "Sampling & Intervals",
                Some("Update cadences for the overlay sensors, HUD text/graphs, and telemetry CSV."),
            );

            // Every control: label on the left, slider right-aligned.
            ui.horizontal(|ui| {
                ui.label("Poll interval (ms)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Slider::new(&mut self.cfg.poll_interval_ms, 100..=1000).step_by(50.0))
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
            });
            ui.label(
                RichText::new("Sensor read tick for GPU, CPU, RAM, disk and telemetry rows.")
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("FPS / frametime text (ms)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Slider::new(&mut self.cfg.frame_stats_interval_ms, 0..=2000)
                                .step_by(50.0)
                                .suffix(" ms (0 = poll rate)"),
                        )
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Graph refresh (ms)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Slider::new(&mut self.cfg.graph_interval_ms, 16..=2000))
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Graph history length (frames)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Slider::new(&mut self.cfg.frametime_graph_samples, 30..=300)
                                .suffix(" frames"),
                        )
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Telemetry CSV rows (ms)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Slider::new(&mut self.cfg.telemetry.interval_ms, 0..=5000)
                                .step_by(250.0)
                                .suffix(" ms (0 = poll rate)"),
                        )
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
            });
            ui.label(
                RichText::new("One row per poll tick when 0 (effective minimum 250 ms).")
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
        });
    }

    fn stat_tile(ui: &mut egui::Ui, title: &str, value: &str, hint: &str) {
        egui::Frame::none()
            .fill(BG_ELEVATED)
            .rounding(Rounding::same(6.0))
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .inner_margin(Margin::same(12.0))
            .show(ui, |ui| {
                ui.set_min_width(150.0);
                ui.label(RichText::new(title).size(11.5).color(TEXT_SECONDARY));
                ui.add_space(2.0);
                ui.label(RichText::new(value).size(15.0).strong().color(TEXT_PRIMARY));
                if !hint.is_empty() {
                    ui.add_space(2.0);
                    ui.label(RichText::new(hint).size(10.5).color(TEXT_MUTED));
                }
            });
    }

    fn proc_kind_color(kind: ProcKind) -> Color32 {
        match kind {
            ProcKind::Graphics => TEXT_SECONDARY,
            ProcKind::Compute => ACCENT,
            ProcKind::Both => STATUS_OK,
        }
    }

    fn ui_vram(&mut self, ui: &mut egui::Ui) {
        // Summary bar
        card_frame().show(ui, |ui| {
            section_title(
                ui,
                "VRAM Summary",
                Some("Live GPU memory from NVML. Auto-refreshes every 2 s while this tab is open."),
            );
            match &self.vram {
                None => {
                    ui.label(
                        RichText::new("No sample yet — NVIDIA NVML unavailable?")
                            .size(12.5)
                            .color(TEXT_MUTED),
                    );
                }
                Some(p) => {
                    let safe = p.free_mb.saturating_sub(1024);
                    ui.horizontal(|ui| {
                        Self::stat_tile(
                            ui,
                            "Total Used",
                            &format!("{} / {} MiB", p.used_mb, p.total_mb),
                            "",
                        );
                        ui.add_space(10.0);
                        Self::stat_tile(ui, "Free", &format!("{} MiB", p.free_mb), "");
                        ui.add_space(10.0);
                        Self::stat_tile(
                            ui,
                            "Safe Game Budget",
                            &format!("{} MiB", safe),
                            "Free minus 1 GiB driver/VKD3D cushion",
                        );
                    });
                }
            }
        });

        // Top-10 table
        ui.add_space(14.0);
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Top 10 VRAM Consumers")
                        .size(15.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Refresh").size(12.5))
                                .rounding(Rounding::same(6.0))
                                .min_size(Vec2::new(90.0, 30.0)),
                        )
                        .clicked()
                    {
                        self.refresh_vram();
                    }
                });
            });
            ui.add_space(10.0);

            let total_mb = self.vram.as_ref().map(|p| p.total_mb).unwrap_or(0);
            let procs: Vec<huxell_common::gpu::VramProcess> = self
                .vram
                .as_ref()
                .map(|p| p.procs.iter().take(10).cloned().collect())
                .unwrap_or_default();

            if procs.is_empty() {
                ui.label(
                    RichText::new(if self.vram.is_none() {
                        "Waiting for the first sample..."
                    } else {
                        "No GPU processes found."
                    })
                    .size(12.5)
                    .color(TEXT_MUTED),
                );
                return;
            }

            egui::Grid::new("vram_top10")
                .num_columns(5)
                .spacing([24.0, 6.0])
                .show(ui, |ui| {
                    let header = |ui: &mut egui::Ui, text: &str| {
                        ui.label(RichText::new(text).size(11.5).color(TEXT_SECONDARY));
                    };
                    header(ui, "Process");
                    header(ui, "PID");
                    header(ui, "Type");
                    header(ui, "VRAM (MiB)");
                    header(ui, "% of Total");
                    ui.end_row();

                    for pr in &procs {
                        ui.label(RichText::new(&pr.name).size(12.5).color(TEXT_PRIMARY));
                        ui.label(RichText::new(pr.pid.to_string()).size(12.5).color(TEXT_MUTED));
                        ui.label(
                            RichText::new(pr.kind.label())
                                .size(12.5)
                                .color(Self::proc_kind_color(pr.kind)),
                        );
                        ui.label(RichText::new(format!("{}", pr.vram_mb)).size(12.5));
                        let pct = if total_mb > 0 {
                            pr.vram_mb as f32 * 100.0 / total_mb as f32
                        } else {
                            0.0
                        };
                        ui.label(
                            RichText::new(format!("{pct:.1}%"))
                                .size(12.5)
                                .color(TEXT_SECONDARY),
                        );
                        ui.end_row();
                    }
                });
        });
    }

    fn ui_recording(&mut self, ui: &mut egui::Ui) {
        card_frame().show(ui, |ui| {
            section_title(
                ui,
                "Recording Mode",
                Some("Choose what gets captured when you start recording or press the telemetry hotkey."),
            );

            ui.horizontal(|ui| {
                ui.label("Capture mode");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if segmented_choice(
                        ui,
                        &mut self.cfg.telemetry.record_video,
                        &[
                            (false, "Telemetry Only"),
                            (true, "Telemetry + Video"),
                        ],
                    ) {
                        self.dirty = true;
                    }
                });
            });

            ui.add_space(8.0);
            let mode_desc = if self.cfg.telemetry.record_video {
                "Records CSV, frametimes, meta.json, and gpu-screen-recorder HEVC video."
            } else {
                "Records CSV, frametimes, and meta.json only (zero video encoder overhead)."
            };
            ui.label(RichText::new(mode_desc).size(12.0).color(TEXT_MUTED));

            ui.add_space(16.0);
            ui.separator();
            ui.add_space(12.0);

            ui.horizontal(|ui| {
                ui.label("Telemetry output folder");
                let mut browse = false;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new("Browse...")
                                .rounding(Rounding::same(6.0))
                                .min_size(Vec2::new(84.0, 26.0)),
                        )
                        .clicked()
                    {
                        browse = true;
                    }
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.cfg.telemetry.path)
                                .desired_width(180.0),
                        )
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
                if browse {
                    self.browse_folder(FolderField::Telemetry);
                }
            });
            ui.add_space(12.0);

            ui.horizontal(|ui| {
                let is_rec = self.cfg.telemetry.enabled;
                let btn_label = if is_rec {
                    "Stop Recording"
                } else {
                    "Start Recording"
                };
                let btn_fill = if is_rec { STATUS_REC } else { ACCENT };
                let btn = egui::Button::new(RichText::new(btn_label).size(13.0).color(Color32::WHITE))
                    .fill(btn_fill)
                    .rounding(Rounding::same(6.0))
                    .min_size(Vec2::new(140.0, 34.0));

                if ui.add(btn).clicked() {
                    self.cfg.telemetry.enabled = !self.cfg.telemetry.enabled;
                    self.save_config();
                }

                ui.add_space(8.0);

                if ui
                    .add(
                        egui::Button::new("Open Folder")
                            .rounding(Rounding::same(6.0))
                            .min_size(Vec2::new(110.0, 34.0)),
                    )
                    .clicked()
                {
                    open_telemetry_folder(&self.cfg.telemetry.path);
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if is_rec {
                        ui.label(RichText::new("Recording Active").size(12.5).color(STATUS_REC));
                        status_dot(ui, STATUS_REC);
                    } else {
                        ui.label(RichText::new("Idle").size(12.5).color(TEXT_MUTED));
                    }
                });
            });
        });

        if self.cfg.telemetry.record_video {
            ui.add_space(14.0);
            card_frame().show(ui, |ui| {
                section_title(
                    ui,
                    "Video Settings",
                    Some("Used when Telemetry + Video is active."),
                );

                ui.horizontal(|ui| {
                    ui.label("Output / Monitor");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let current = self.cfg.telemetry.video_output.clone();
                        let mut options = self.available_outputs.clone();
                        if !current.is_empty() && !options.contains(&current) {
                            options.push(current.clone());
                        }
                        egui::ComboBox::from_id_source("video_output")
                            .selected_text(&current)
                            .width(140.0)
                            .show_ui(ui, |ui| {
                                for opt in &options {
                                    if ui
                                        .selectable_value(
                                            &mut self.cfg.telemetry.video_output,
                                            opt.clone(),
                                            opt,
                                        )
                                        .changed()
                                    {
                                        self.dirty = true;
                                    }
                                }
                            });
                    });
                });
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label("Framerate (FPS)");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Slider::new(&mut self.cfg.telemetry.video_fps, 30..=120).step_by(10.0))
                            .changed()
                        {
                            self.dirty = true;
                        }
                    });
                });
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label("Codec");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut codec = self.cfg.telemetry.video_codec.as_str();
                        if segmented_choice(
                            ui,
                            &mut codec,
                            &[("hevc", "HEVC"), ("h264", "H.264"), ("av1", "AV1")],
                        ) {
                            self.cfg.telemetry.video_codec = codec.to_string();
                            self.dirty = true;
                        }
                    });
                });
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label("Quality");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut qual = self.cfg.telemetry.video_quality.as_str();
                        if segmented_choice(
                            ui,
                            &mut qual,
                            &[
                                ("medium", "Medium"),
                                ("high", "High"),
                                ("very_high", "Very High"),
                            ],
                        ) {
                            self.cfg.telemetry.video_quality = qual.to_string();
                            self.dirty = true;
                        }
                    });
                });
            });
        }

        ui.add_space(14.0);
        card_frame().show(ui, |ui| {
            section_title(
                ui,
                "Capture & Standalone Recording",
                Some("On-demand screenshot and video-only recording via gpu-screen-recorder. Zero overhead when idle."),
            );

            ui.horizontal(|ui| {
                ui.label("Take Screenshot");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new("Capture Now")
                                .rounding(Rounding::same(6.0))
                                .min_size(Vec2::new(110.0, 30.0)),
                        )
                        .clicked()
                    {
                        let _ = send_ctl("screenshot");
                        self.set_toast("Screenshot triggered");
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Screenshot format");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut fmt = self.cfg.capture.screenshot_format.as_str();
                    if segmented_choice(
                        ui,
                        &mut fmt,
                        &[("png", "PNG"), ("jpg", "JPG")],
                    ) {
                        self.cfg.capture.screenshot_format = fmt.to_string();
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Screenshot folder");
                let mut browse = false;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new("Browse...")
                                .rounding(Rounding::same(6.0))
                                .min_size(Vec2::new(84.0, 26.0)),
                        )
                        .clicked()
                    {
                        browse = true;
                    }
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.cfg.capture.screenshot_dir)
                                .desired_width(180.0),
                        )
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
                if browse {
                    self.browse_folder(FolderField::Screenshot);
                }
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Video folder");
                let mut browse = false;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new("Browse...")
                                .rounding(Rounding::same(6.0))
                                .min_size(Vec2::new(84.0, 26.0)),
                        )
                        .clicked()
                    {
                        browse = true;
                    }
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.cfg.capture.video_dir)
                                .desired_width(180.0),
                        )
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
                if browse {
                    self.browse_folder(FolderField::Video);
                }
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Output / Monitor");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut options = self.available_outputs.clone();
                    options.insert(0, String::new());
                    egui::ComboBox::from_id_source("capture_output")
                        .selected_text(if self.cfg.capture.capture_output.is_empty() {
                            format!("Auto ({})", self.cfg.telemetry.video_output)
                        } else {
                            self.cfg.capture.capture_output.clone()
                        })
                        .width(140.0)
                        .show_ui(ui, |ui| {
                            for opt in &options {
                                let label = if opt.is_empty() {
                                    format!("Auto ({})", self.cfg.telemetry.video_output)
                                } else {
                                    opt.clone()
                                };
                                if ui
                                    .selectable_value(
                                        &mut self.cfg.capture.capture_output,
                                        opt.clone(),
                                        label,
                                    )
                                    .changed()
                                {
                                    self.dirty = true;
                                }
                            }
                        });
                });
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Framerate (FPS)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Slider::new(&mut self.cfg.capture.video_fps, 30..=120)
                                .step_by(10.0),
                        )
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Codec");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut codec = self.cfg.capture.video_codec.as_str();
                    if segmented_choice(
                        ui,
                        &mut codec,
                        &[("hevc", "HEVC"), ("h264", "H.264"), ("av1", "AV1")],
                    ) {
                        self.cfg.capture.video_codec = codec.to_string();
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Quality");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut qual = self.cfg.capture.video_quality.as_str();
                    if segmented_choice(
                        ui,
                        &mut qual,
                        &[
                            ("medium", "Medium"),
                            ("high", "High"),
                            ("very_high", "Very High"),
                            ("ultra", "Ultra"),
                        ],
                    ) {
                        self.cfg.capture.video_quality = qual.to_string();
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Record audio");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.checkbox(&mut self.cfg.capture.record_audio, "").changed() {
                        self.dirty = true;
                    }
                });
            });

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Use the Standalone Recording hotkey (or huxell-ctl record-toggle) to start/stop video-only recording.")
                        .size(12.0)
                        .color(TEXT_MUTED),
                );
            });
        });
    }

    fn ui_hotkeys(&mut self, ui: &mut egui::Ui) {
        card_frame().show(ui, |ui| {
            section_title(
                ui,
                "Global Hotkeys",
                Some("Click a shortcut button and press your desired key combination (Esc to cancel)."),
            );

            // Toggle Overlay Hotkey
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Toggle Overlay Hotkey").size(13.5).color(TEXT_PRIMARY));
                    ui.label(
                        RichText::new("Show or hide the HuXell overlay")
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let listening = self.recording_hotkey == Some(HotkeyTarget::Overlay);
                    let label = if listening {
                        "Press keys...".to_string()
                    } else {
                        self.cfg.hotkey_toggle.clone()
                    };
                    let btn = egui::Button::new(label)
                        .fill(if listening { ACCENT_SOFT } else { BG_ELEVATED })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if listening { ACCENT } else { BORDER_SUBTLE },
                        ))
                        .min_size(Vec2::new(130.0, 32.0));
                    if ui.add(btn).clicked() {
                        self.recording_hotkey = if listening {
                            None
                        } else {
                            Some(HotkeyTarget::Overlay)
                        };
                    }
                });
            });

            ui.add_space(14.0);
            ui.separator();
            ui.add_space(14.0);

            // Toggle Telemetry Hotkey
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Toggle Telemetry Hotkey").size(13.5).color(TEXT_PRIMARY));
                    ui.label(
                        RichText::new("Start or stop recording using your selected Recording Mode")
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let listening = self.recording_hotkey == Some(HotkeyTarget::Telemetry);
                    let label = if listening {
                        "Press keys...".to_string()
                    } else {
                        self.cfg.hotkey_telemetry.clone()
                    };
                    let btn = egui::Button::new(label)
                        .fill(if listening { ACCENT_SOFT } else { BG_ELEVATED })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if listening { ACCENT } else { BORDER_SUBTLE },
                        ))
                        .min_size(Vec2::new(130.0, 32.0));
                    if ui.add(btn).clicked() {
                        self.recording_hotkey = if listening {
                            None
                        } else {
                            Some(HotkeyTarget::Telemetry)
                        };
                    }
                });
            });

            ui.add_space(14.0);
            ui.separator();
            ui.add_space(14.0);

            // Screenshot Hotkey
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Screenshot Hotkey").size(13.5).color(TEXT_PRIMARY));
                    ui.label(
                        RichText::new("Capture a single screenshot with gpu-screen-recorder")
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let listening = self.recording_hotkey == Some(HotkeyTarget::Screenshot);
                    let label = if listening {
                        "Press keys...".to_string()
                    } else {
                        self.cfg.hotkey_screenshot.clone()
                    };
                    let btn = egui::Button::new(label)
                        .fill(if listening { ACCENT_SOFT } else { BG_ELEVATED })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if listening { ACCENT } else { BORDER_SUBTLE },
                        ))
                        .min_size(Vec2::new(130.0, 32.0));
                    if ui.add(btn).clicked() {
                        self.recording_hotkey = if listening {
                            None
                        } else {
                            Some(HotkeyTarget::Screenshot)
                        };
                    }
                });
            });

            ui.add_space(14.0);
            ui.separator();
            ui.add_space(14.0);

            // Standalone Recording Hotkey
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Standalone Recording Hotkey").size(13.5).color(TEXT_PRIMARY));
                    ui.label(
                        RichText::new("Start or stop video-only recording (no telemetry logging)")
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let listening = self.recording_hotkey == Some(HotkeyTarget::Recording);
                    let label = if listening {
                        "Press keys...".to_string()
                    } else {
                        self.cfg.hotkey_recording.clone()
                    };
                    let btn = egui::Button::new(label)
                        .fill(if listening { ACCENT_SOFT } else { BG_ELEVATED })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if listening { ACCENT } else { BORDER_SUBTLE },
                        ))
                        .min_size(Vec2::new(130.0, 32.0));
                    if ui.add(btn).clicked() {
                        self.recording_hotkey = if listening {
                            None
                        } else {
                            Some(HotkeyTarget::Recording)
                        };
                    }
                });
            });
        });
    }
}

/// Expand a leading `~` to `$HOME` and resolve to an absolute path.
fn expand_tilde_path(configured: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        PathBuf::from(&home)
    } else if trimmed == "~" {
        PathBuf::from(&home)
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        PathBuf::from(&home).join(rest)
    } else {
        PathBuf::from(trimmed)
    }
}

/// Starting directory for the folder chooser: the currently configured folder
/// if it exists, otherwise `$HOME`.
fn start_dir_for(configured: &str) -> PathBuf {
    let dir = expand_tilde_path(configured);
    if dir.is_dir() {
        dir
    } else {
        PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string()))
    }
}

/// Spawn a native folder chooser. `kdialog` (Qt/KDE native) is preferred and
/// works on Plasma Wayland; `zenity` is the fallback. Runs async so the UI
/// thread never blocks.
fn spawn_folder_dialog(start: &Path) -> Option<std::process::Child> {
    let kdialog = std::process::Command::new("kdialog")
        .arg("--getexistingdirectory")
        .arg(start)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    match kdialog {
        Ok(child) => return Some(child),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!("huxell-settings: kdialog failed: {e}");
            return None;
        }
    }
    let zenity = std::process::Command::new("zenity")
        .arg("--file-selection")
        .arg("--directory")
        .arg("--title")
        .arg("Select folder")
        .arg(start)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    match zenity {
        Ok(child) => Some(child),
        Err(e) => {
            eprintln!("huxell-settings: zenity failed: {e}");
            None
        }
    }
}

fn open_telemetry_folder(configured_path: &str) {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    let trimmed = configured_path.trim();
    let dir = if trimmed.is_empty() {
        PathBuf::from(&home).join(".local/state/huxell")
    } else if trimmed == "~" {
        PathBuf::from(&home)
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        PathBuf::from(&home).join(rest)
    } else {
        PathBuf::from(trimmed)
    };
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}

fn apply_kde_shortcut(
    script_id: &str,
    name: &str,
    description: &str,
    action_title: &str,
    service_name: &str,
    hotkey: &str,
) {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/axell".to_string());
    let script_root = Path::new(&home).join(".local/share/kwin/scripts").join(script_id);
    let code_dir = script_root.join("contents/code");
    let _ = std::fs::create_dir_all(&code_dir);

    let metadata = format!(
        r#"{{
    "KPackageStructure": "KWin/Script",
    "KPlugin": {{
        "Authors": [{{ "Name": "HuXell" }}],
        "Description": "{description}",
        "Id": "{script_id}",
        "Name": "{name}",
        "Version": "1.0"
    }},
    "X-Plasma-API": "javascript",
    "X-Plasma-MainScript": "code/main.js"
}}
"#
    );
    let _ = std::fs::write(script_root.join("metadata.json"), metadata);

    let js_hotkey = hotkey.replace('\\', "\\\\").replace('"', "\\\"");
    let js = format!(
        "registerShortcut(\"{action_title}\", \"{description}\", \"{js_hotkey}\", function() {{\n\
         \x20   callDBus(\"org.freedesktop.systemd1\", \"/org/freedesktop/systemd1\",\n\
         \x20            \"org.freedesktop.systemd1.Manager\", \"StartUnit\",\n\
         \x20            \"{service_name}\", \"replace\");\n\
         }});\n"
    );
    let main_js = code_dir.join("main.js");
    if let Err(e) = std::fs::write(&main_js, js) {
        eprintln!("huxell-settings: script write failed: {e}");
        return;
    }

    let enabled_key = format!("{script_id}Enabled");
    let _ = std::process::Command::new("kwriteconfig6")
        .args(["--file", "kwinrc", "--group", "Plugins", "--key", &enabled_key, "true"])
        .status();

    // Update kglobalshortcutsrc directly so KGlobalAccel picks up the new binding
    // (KWin's registerShortcut only sets the default on first registration).
    let kglobal_val = format!("{hotkey},none,{description}");
    let _ = std::process::Command::new("kwriteconfig6")
        .args([
            "--file",
            "kglobalshortcutsrc",
            "--group",
            "kwin",
            "--key",
            action_title,
            &kglobal_val,
        ])
        .status();

    let _ = std::process::Command::new("qdbus6")
        .args(["org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting.unloadScript", script_id])
        .status();
    let _ = std::process::Command::new("qdbus6")
        .args([
            "org.kde.kglobalaccel",
            "/kglobalaccel",
            "org.kde.KGlobalAccel.unregister",
            "kwin",
            action_title,
        ])
        .status();
    let _ = std::process::Command::new("qdbus6")
        .args([
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting.loadScript",
            &main_js.to_string_lossy(),
            script_id,
        ])
        .status();
    let _ = std::process::Command::new("qdbus6")
        .args(["org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting.start"])
        .status();
    let _ = std::process::Command::new("qdbus6")
        .args(["org.kde.KWin", "/KWin", "org.kde.KWin.reconfigure"])
        .status();
}

fn configure_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_MAIN;
    visuals.panel_fill = BG_MAIN;
    visuals.extreme_bg_color = BG_MAIN;
    visuals.widgets.noninteractive.bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(44, 48, 57);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.bg_fill = ACCENT_SOFT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    ctx.set_visuals(visuals);
}

fn main() -> eframe::Result {
    let icon = egui::IconData {
        rgba: APP_ICON_RGBA.to_vec(),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("huxell-settings")
            .with_inner_size([1060.0, 800.0])
            .with_min_inner_size([820.0, 560.0])
            .with_icon(icon)
            .with_title("HuXell Settings"),
        ..Default::default()
    };

    eframe::run_native(
        "HuXell Settings",
        options,
        Box::new(|cc| {
            configure_visuals(&cc.egui_ctx);
            let path = config_path();
            Ok(Box::new(SettingsApp::load(&path)))
        }),
    )
}
