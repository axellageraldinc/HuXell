//! Native KDE Plasma 6 / freedesktop StatusNotifierItem system tray icon.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ksni::blocking::TrayMethods;
use ksni::{Icon, MenuItem, Tray};

use crate::Visibility;

pub struct HuXellTray {
    visibility: Arc<Mutex<Visibility>>,
    shown: Arc<AtomicBool>,
    quit: Arc<AtomicBool>,
}

/// Generate a crisp 22x22 ARGB32 (network byte order) pulse icon for KDE tray.
fn pulse_icon() -> Icon {
    const S: usize = 22;
    let mut data = vec![0u8; S * S * 4];
    let set_px = |buf: &mut [u8], x: usize, y: usize, a: u8, r: u8, g: u8, b: u8| {
        if x < S && y < S {
            let i = (y * S + x) * 4;
            buf[i] = a;
            buf[i + 1] = r;
            buf[i + 2] = g;
            buf[i + 3] = b;
        }
    };

    // Dark rounded square background
    for y in 1..S - 1 {
        for x in 1..S - 1 {
            let corner = (x <= 2 || x >= S - 3) && (y <= 2 || y >= S - 3);
            if !corner {
                let border = x == 1 || x == S - 2 || y == 1 || y == S - 2;
                if border {
                    set_px(&mut data, x, y, 255, 74, 222, 128); // mint green border
                } else {
                    set_px(&mut data, x, y, 240, 18, 22, 30); // dark fill
                }
            }
        }
    }

    // Bright green ECG pulse waveform across the center
    let wave: &[(usize, usize)] = &[
        (3, 11), (4, 11), (5, 11), (6, 11),
        (7, 10), (8, 8), (9, 6), (9, 7),
        (10, 9), (10, 11), (10, 13), (11, 15), (11, 14),
        (12, 12), (13, 10), (14, 11), (15, 11), (16, 11), (17, 11), (18, 11),
    ];
    for &(x, y) in wave {
        set_px(&mut data, x, y, 255, 110, 245, 160);
        if y + 1 < S - 2 {
            set_px(&mut data, x, y + 1, 180, 74, 222, 128);
        }
    }

    Icon {
        width: S as i32,
        height: S as i32,
        data,
    }
}

fn launch_settings() {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/axell".to_string());
    let bin = std::path::Path::new(&home).join(".local/bin/huxell-settings");
    let _ = std::process::Command::new(bin)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

impl Tray for HuXellTray {
    fn id(&self) -> String {
        "huxell".into()
    }

    fn title(&self) -> String {
        "HuXell Overlay".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![pulse_icon()]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let is_shown = self.shown.load(Ordering::Relaxed);
        let mut vis = self.visibility.lock().unwrap();
        *vis = if is_shown {
            Visibility::ForcedOff
        } else {
            Visibility::ForcedOn
        };
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        use ksni::menu::*;
        let is_shown = self.shown.load(Ordering::Relaxed);
        vec![
            StandardItem {
                label: if is_shown {
                    "Hide Overlay".into()
                } else {
                    "Show Overlay".into()
                },
                activate: Box::new(|this: &mut Self| {
                    let s = this.shown.load(Ordering::Relaxed);
                    *this.visibility.lock().unwrap() = if s {
                        Visibility::ForcedOff
                    } else {
                        Visibility::ForcedOn
                    };
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Auto Mode (Games Only)".into(),
                activate: Box::new(|this: &mut Self| {
                    *this.visibility.lock().unwrap() = Visibility::Auto;
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Open Settings…".into(),
                activate: Box::new(|_: &mut Self| {
                    launch_settings();
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit HuXell".into(),
                activate: Box::new(|this: &mut Self| {
                    this.quit.store(true, Ordering::Relaxed);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub fn spawn_tray(
    visibility: Arc<Mutex<Visibility>>,
    shown: Arc<AtomicBool>,
    quit: Arc<AtomicBool>,
) -> Option<ksni::blocking::Handle<HuXellTray>> {
    let tray = HuXellTray {
        visibility,
        shown,
        quit,
    };
    match tray.spawn() {
        Ok(h) => Some(h),
        Err(e) => {
            eprintln!("huxell: tray icon unavailable ({e})");
            None
        }
    }
}
