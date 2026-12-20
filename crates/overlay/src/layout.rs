//! Layout planning: turns config + telemetry into structured metric items.

use huxell_common::config::{Config, MetricId, Orientation};
use huxell_common::Telemetry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Fps,
    Gpu,
    Cpu,
    Ram,
    Rec,
    Log,
    Vid,
    Toast,
}

#[derive(Debug, Clone)]
pub struct LayoutItem {
    pub label: String,
    pub value: String,
    pub category: Category,
}

#[derive(Debug, Clone)]
pub struct LayoutPlan {
    pub orientation: Orientation,
    pub items: Vec<LayoutItem>,
    pub has_graph: bool,
    pub has_game_frames: bool,
}

impl LayoutPlan {
    pub fn build(
        cfg: &Config,
        t: &Telemetry,
        metrics_active: bool,
        video_active: bool,
        vid_active: bool,
        toast: Option<&str>,
    ) -> Self {
        let mut items = Vec::new();
        let mut has_graph = false;
        let has_game_frames = t.frames.is_some();

        let vertical = cfg.orientation == Orientation::Vertical;
        let mut last_cat: Option<Category> = None;

        let mut push_item = |cat: Category,
                             vert_label: &str,
                             horiz_group_label: &str,
                             horiz_sub_label: &str,
                             value: String| {
            let label = if vertical {
                vert_label.to_string()
            } else if last_cat != Some(cat) {
                if horiz_sub_label.is_empty() {
                    horiz_group_label.to_string()
                } else {
                    format!("{horiz_group_label} {horiz_sub_label}")
                }
            } else {
                horiz_sub_label.to_string()
            };
            last_cat = Some(cat);
            items.push(LayoutItem {
                label,
                value,
                category: cat,
            });
        };

        for entry in &cfg.metrics {
            if !entry.enabled {
                continue;
            }
            match entry.id {
                MetricId::FpsCurrent => {
                    let val = t
                        .frames
                        .as_ref()
                        .map(|f| format!("{:.0}", f.fps_current))
                        .unwrap_or_else(|| "--".into());
                    push_item(Category::Fps, "FPS", "FPS", "", val);
                }
                MetricId::FpsAvg => {
                    let val = t
                        .frames
                        .as_ref()
                        .map(|f| format!("{:.0}", f.fps_avg))
                        .unwrap_or_else(|| "--".into());
                    push_item(Category::Fps, "FPS Avg", "FPS", "Avg", val);
                }
                MetricId::Fps1PercentLow => {
                    let val = t
                        .frames
                        .as_ref()
                        .map(|f| format!("{:.0}", f.fps_1pct_low))
                        .unwrap_or_else(|| "--".into());
                    push_item(Category::Fps, "1% Low", "FPS", "1%", val);
                }
                MetricId::FrametimeMs => {
                    let val = t
                        .frames
                        .as_ref()
                        .map(|f| format!("{:.1}ms", f.frametime_ms))
                        .unwrap_or_else(|| "--ms".into());
                    push_item(Category::Fps, "Frametime", "FT", "", val);
                }
                MetricId::FrametimeGraph => {
                    has_graph = true;
                }
                MetricId::GpuUtil => {
                    if let Some(g) = &t.gpu {
                        push_item(Category::Gpu, "GPU Usage", "GPU", "", format!("{}%", g.util_percent));
                    }
                }
                MetricId::GpuCoreClock => {
                    if let Some(g) = &t.gpu {
                        push_item(
                            Category::Gpu,
                            "GPU Clock",
                            "GPU",
                            "",
                            format!("{}MHz", g.core_clock_mhz),
                        );
                    }
                }
                MetricId::GpuMemClock => {
                    if let Some(g) = &t.gpu {
                        push_item(
                            Category::Gpu,
                            "GPU Mem",
                            "GPU",
                            "Mem",
                            format!("{}MHz", g.mem_clock_mhz),
                        );
                    }
                }
                MetricId::GpuTemp => {
                    if let Some(g) = &t.gpu {
                        push_item(Category::Gpu, "GPU Temp", "GPU", "", format!("{}°C", g.temp_c));
                    }
                }
                MetricId::GpuPower => {
                    if let Some(g) = &t.gpu {
                        push_item(Category::Gpu, "GPU Power", "GPU", "", format!("{:.0}W", g.power_w));
                    }
                }
                MetricId::GpuVram => {
                    if let Some(g) = &t.gpu {
                        push_item(
                            Category::Gpu,
                            "VRAM",
                            "VRAM",
                            "VRAM",
                            format!(
                                "{:.1}/{:.0}G",
                                g.vram_used_mb as f32 / 1024.0,
                                g.vram_total_mb as f32 / 1024.0
                            ),
                        );
                    }
                }
                MetricId::CpuUtil => {
                    if let Some(c) = &t.cpu {
                        push_item(
                            Category::Cpu,
                            "CPU Usage",
                            "CPU",
                            "",
                            format!("{:.0}%", c.util_percent),
                        );
                    }
                }
                MetricId::CpuClocks => {
                    if let Some(c) = &t.cpu {
                        push_item(
                            Category::Cpu,
                            "CPU Clock",
                            "CPU",
                            "",
                            format!("{:.2}GHz", c.clock_avg_mhz as f64 / 1000.0),
                        );
                    }
                }
                MetricId::CpuTemp => {
                    if let Some(c) = &t.cpu {
                        push_item(
                            Category::Cpu,
                            "CPU Temp",
                            "CPU",
                            "",
                            format!("{}°C", c.temp_c.round() as i32),
                        );
                    }
                }
                MetricId::CpuPower => {
                    if let Some(c) = &t.cpu {
                        push_item(Category::Cpu, "CPU Power", "CPU", "", format!("{:.0}W", c.power_w));
                    }
                }
                MetricId::RamUsage => {
                    if let Some(r) = &t.ram {
                        push_item(
                            Category::Ram,
                            "RAM",
                            "RAM",
                            "",
                            format!("{:.1}/{:.0}G", r.used_gib, r.total_gib),
                        );
                    }
                }
            }
        }

        if video_active {
            items.push(LayoutItem {
                label: "●".into(),
                value: "REC".into(),
                category: Category::Rec,
            });
        } else if metrics_active {
            items.push(LayoutItem {
                label: "●".into(),
                value: "LOG".into(),
                category: Category::Log,
            });
        }
        if vid_active {
            items.push(LayoutItem {
                label: "●".into(),
                value: "VID".into(),
                category: Category::Vid,
            });
        }

        // Transient toast (screenshot saved, recording started/stopped, …)
        if let Some(msg) = toast {
            items.insert(
                0,
                LayoutItem {
                    label: msg.to_string(),
                    value: String::new(),
                    category: Category::Toast,
                },
            );
        }

        // Fallback so an enabled-but-empty HUD still renders something visible
        if items.is_empty() {
            items.push(LayoutItem {
                label: "HuXell".into(),
                value: "ready".into(),
                category: Category::Fps,
            });
        }

        LayoutPlan {
            orientation: cfg.orientation,
            items,
            has_graph,
            has_game_frames,
        }
    }
}
