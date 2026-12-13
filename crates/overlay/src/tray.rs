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

const TRAY_ICON_ARGB: &[u8] = include_bytes!("../../../assets/huxell-tray-32.argb");

/// Embedded 32x32 ARGB32 (network byte order) HuXell stopwatch/viewfinder logo.
fn huxell_icon() -> Icon {
    Icon {
        width: 32,
        height: 32,
        data: TRAY_ICON_ARGB.to_vec(),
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
        vec![huxell_icon()]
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
