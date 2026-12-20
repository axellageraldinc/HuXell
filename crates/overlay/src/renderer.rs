//! CPU-side HUD rendering with tiny-skia + fontdue into a premultiplied RGBA pixmap.
//! Supports both Vertical (two-column aligned) and Horizontal (sleek top/bottom bar) layouts.

use crate::layout::{Category, LayoutPlan};
use huxell_common::config::Orientation;
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform,
};

fn category_label_color(cat: Category) -> Color {
    match cat {
        Category::Fps => Color::from_rgba8(251, 191, 36, 255),   // warm amber/gold
        Category::Gpu => Color::from_rgba8(74, 222, 128, 255),   // emerald green
        Category::Cpu => Color::from_rgba8(96, 165, 250, 255),   // sky blue
        Category::Ram => Color::from_rgba8(192, 132, 252, 255),  // lavender purple
        Category::Rec => Color::from_rgba8(248, 113, 113, 255),  // recording red
        Category::Log => Color::from_rgba8(251, 191, 36, 255),   // logging amber
        Category::Vid => Color::from_rgba8(45, 212, 191, 255),   // standalone recording teal
        Category::Toast => Color::from_rgba8(244, 246, 250, 255), // toast white
    }
}

fn value_color() -> Color {
    Color::from_rgba8(244, 246, 250, 255)
}

fn muted_color() -> Color {
    Color::from_rgba8(148, 163, 184, 200)
}

const FONT_PATHS: &[&str] = &[
    "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
];

fn load_font(scale: f32) -> Option<fontdue::Font> {
    for path in FONT_PATHS {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(f) = fontdue::Font::from_bytes(
                bytes,
                fontdue::FontSettings {
                    scale,
                    ..Default::default()
                },
            ) {
                return Some(f);
            }
        }
    }
    None
}

pub struct Renderer {
    font: fontdue::Font,
    pub font_size: f32,
}

impl Renderer {
    pub fn new(font_size: f32) -> Option<Self> {
        let font = load_font(font_size.max(8.0))?;
        Some(Renderer { font, font_size })
    }

    pub fn render(
        &self,
        plan: &LayoutPlan,
        bg_alpha: f32,
        padding: f32,
        corner_radius: f32,
        graph_samples: &[f64],
    ) -> Pixmap {
        match plan.orientation {
            Orientation::Vertical => {
                self.render_vertical(plan, bg_alpha, padding, corner_radius, graph_samples)
            }
            Orientation::Horizontal => {
                self.render_horizontal(plan, bg_alpha, padding, corner_radius, graph_samples)
            }
        }
    }

    fn render_vertical(
        &self,
        plan: &LayoutPlan,
        bg_alpha: f32,
        padding: f32,
        corner_radius: f32,
        graph_samples: &[f64],
    ) -> Pixmap {
        let line_h = (self.font_size * 1.42).round();
        let col_gap = (self.font_size * 1.1).round();
        let sep_h = 10.0_f32; // vertical breathing room + 1px divider between category groups

        let mut max_label_w: f32 = 0.0;
        let mut max_val_w: f32 = 0.0;
        let mut num_seps: usize = 0;
        for (i, item) in plan.items.iter().enumerate() {
            max_label_w = max_label_w.max(self.measure(&item.label));
            max_val_w = max_val_w.max(self.measure(&item.value));
            if i > 0 && plan.items[i - 1].category != item.category {
                num_seps += 1;
            }
        }

        let show_graph = plan.has_graph;
        let graph_h = if show_graph { 46.0 } else { 0.0 };
        let graph_top_gap = if show_graph { 18.0 } else { 0.0 };
        let min_w = if show_graph { 200.0 } else { 130.0 };

        let content_w = (max_label_w + col_gap + max_val_w).max(min_w);
        let content_h = plan.items.len() as f32 * line_h
            + num_seps as f32 * sep_h
            + graph_top_gap
            + graph_h;

        // Round width up to a 16px bucket so digit changes (e.g. 9% -> 10%) don't trigger
        // constant Wayland layer-shell reconfigures/jitter.
        let pad_x = padding.max(6.0);
        let pad_y = padding.max(6.0);
        let raw_w = (content_w + pad_x * 2.0).ceil() as u32;
        let w = (((raw_w + 15) / 16) * 16).max(2);
        let h = ((content_h + pad_y * 2.0).ceil() as u32).max(2);
        let inner_w = (w as f32 - pad_x * 2.0).max(1.0);

        let mut pixmap = Pixmap::new(w, h).unwrap();
        draw_panel(&mut pixmap, w as f32, h as f32, bg_alpha, corner_radius);

        let cap_h = self.cap_height();
        let mut y = pad_y;
        let mut sep_paint = Paint::default();
        sep_paint.set_color(Color::from_rgba8(255, 255, 255, 36));

        for (i, item) in plan.items.iter().enumerate() {
            if i > 0 && plan.items[i - 1].category != item.category {
                let sy = (y + sep_h * 0.5).round();
                if let Some(rect) = Rect::from_xywh(pad_x, sy, inner_w, 1.0) {
                    pixmap.fill_rect(rect, &sep_paint, Transform::identity(), None);
                }
                y += sep_h;
            }
            let baseline = (y + (line_h + cap_h) * 0.5).round();
            self.draw_text(
                &mut pixmap,
                &item.label,
                pad_x,
                baseline,
                category_label_color(item.category),
            );
            let val_w = self.measure(&item.value);
            let val_x = (w as f32 - pad_x - val_w).max(pad_x + max_label_w + col_gap);
            self.draw_text(&mut pixmap, &item.value, val_x, baseline, value_color());
            y += line_h;
        }

        if show_graph {
            let mut graph_sep = Paint::default();
            graph_sep.set_color(Color::from_rgba8(255, 255, 255, 50));
            let sy = (y + graph_top_gap * 0.5).round();
            if let Some(rect) = Rect::from_xywh(pad_x, sy, inner_w, 1.0) {
                pixmap.fill_rect(rect, &graph_sep, Transform::identity(), None);
            }
            let gy = y + graph_top_gap;
            draw_graph(&mut pixmap, pad_x, gy, inner_w, graph_h, graph_samples);
        }

        pixmap
    }

    fn render_horizontal(
        &self,
        plan: &LayoutPlan,
        bg_alpha: f32,
        padding: f32,
        corner_radius: f32,
        graph_samples: &[f64],
    ) -> Pixmap {
        let label_val_gap = (self.font_size * 0.4).round();
        let same_group_gap = (self.font_size * 0.65).round();
        let diff_group_gap = (self.font_size * 1.4).round();
        let row_h = (self.font_size * 1.4).round().max(22.0);
        let pad_x = (padding * 1.2).clamp(10.0, 24.0);
        let pad_y = (padding * 0.55).clamp(6.0, 14.0);

        let mut item_widths: Vec<(f32, f32)> = Vec::with_capacity(plan.items.len());
        let mut total_w: f32 = 0.0;
        for (i, item) in plan.items.iter().enumerate() {
            let lw = if item.label.is_empty() {
                0.0
            } else {
                self.measure(&item.label)
            };
            let vw = self.measure(&item.value);
            item_widths.push((lw, vw));
            total_w += if lw > 0.0 {
                lw + label_val_gap + vw
            } else {
                vw
            };
            if i + 1 < plan.items.len() {
                let gap = if plan.items[i + 1].category != item.category {
                    diff_group_gap
                } else {
                    same_group_gap
                };
                total_w += gap;
            }
        }

        let show_graph = plan.has_graph;
        let graph_h = if show_graph { 38.0 } else { 0.0 };
        let graph_top_gap = if show_graph { 18.0 } else { 0.0 };

        // Bucket horizontal width to 64px increments so fluctuating numbers never cause
        // constant layer-shell resize glitches on KWin.
        let raw_w = (total_w + pad_x * 2.0).ceil() as u32;
        let w = (((raw_w + 63) / 64) * 64).max(2);
        let content_h = row_h + graph_top_gap + graph_h;
        let h = ((content_h + pad_y * 2.0).ceil() as u32).max(2);
        let inner_w = (w as f32 - pad_x * 2.0).max(1.0);

        let mut pixmap = Pixmap::new(w, h).unwrap();
        draw_panel(&mut pixmap, w as f32, h as f32, bg_alpha, corner_radius);

        let cap_h = self.cap_height();
        let baseline = (pad_y + (row_h + cap_h) * 0.5).round();
        // Center the metric row horizontally inside the bar
        let mut x = ((w as f32 - total_w) * 0.5).max(pad_x).round();

        for (i, (item, &(lw, vw))) in plan.items.iter().zip(item_widths.iter()).enumerate() {
            if lw > 0.0 {
                self.draw_text(
                    &mut pixmap,
                    &item.label,
                    x,
                    baseline,
                    category_label_color(item.category),
                );
                x += lw + label_val_gap;
            }
            self.draw_text(&mut pixmap, &item.value, x, baseline, value_color());
            x += vw;
            if i + 1 < plan.items.len() {
                let diff_group = plan.items[i + 1].category != item.category;
                let gap = if diff_group {
                    diff_group_gap
                } else {
                    same_group_gap
                };
                // Clean vertical divider ONLY between distinct category groups
                if diff_group {
                    let sep_x = (x + gap * 0.5).round();
                    let mut sep_paint = Paint::default();
                    sep_paint.set_color(Color::from_rgba8(255, 255, 255, 60));
                    if let Some(rect) =
                        Rect::from_xywh(sep_x, pad_y + 2.0, 1.0, (row_h - 4.0).max(4.0))
                    {
                        pixmap.fill_rect(rect, &sep_paint, Transform::identity(), None);
                    }
                }
                x += gap;
            }
        }

        // Full-width frametime graph below the metric row, spanning the entire overlay width
        if show_graph {
            let sep_y = (pad_y + row_h + graph_top_gap * 0.5).round();
            let mut sep_paint = Paint::default();
            sep_paint.set_color(Color::from_rgba8(255, 255, 255, 50));
            if let Some(rect) = Rect::from_xywh(pad_x, sep_y, inner_w, 1.0) {
                pixmap.fill_rect(rect, &sep_paint, Transform::identity(), None);
            }
            let gy = pad_y + row_h + graph_top_gap;
            draw_graph(&mut pixmap, pad_x, gy, inner_w, graph_h, graph_samples);
        }

        pixmap
    }

    fn cap_height(&self) -> f32 {
        let h = self.font.metrics('H', self.font_size).height as f32;
        if h > 1.0 {
            h
        } else {
            self.font_size * 0.72
        }
    }

    fn measure(&self, text: &str) -> f32 {
        text.chars()
            .map(|c| self.font.metrics(c, self.font_size).advance_width)
            .sum()
    }

    fn draw_text(&self, pixmap: &mut Pixmap, text: &str, x: f32, baseline: f32, color: Color) {
        let mut cx = x;
        for ch in text.chars() {
            let (glyph, bitmap) = self.font.rasterize(ch, self.font_size);
            let gx = (cx + glyph.xmin as f32).round() as i32;
            // In fontdue, ymin is the vertical offset from baseline to bottom of glyph (+up),
            // so the top of the bitmap is baseline - height - ymin.
            let gy = (baseline - glyph.height as f32 - glyph.ymin as f32).round() as i32;
            blend_glyph(pixmap, &bitmap, glyph.width, gx, gy, color);
            cx += glyph.advance_width;
        }
    }
}

fn draw_panel(pixmap: &mut Pixmap, w: f32, h: f32, bg_alpha: f32, corner_radius: f32) {
    if bg_alpha <= 0.001 {
        return;
    }
    let radius = corner_radius.clamp(0.0, (w.min(h) * 0.5).max(0.0));
    let mut fill = Paint::default();
    fill.anti_alias = true;
    fill.set_color(
        Color::from_rgba(14.0 / 255.0, 17.0 / 255.0, 23.0 / 255.0, bg_alpha.clamp(0.0, 1.0))
            .unwrap(),
    );

    if radius > 0.5 {
        let path = rounded_rect_path(0.5, 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0), radius);
        pixmap.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);

        // Subtle crisp 1px glass border
        let mut stroke_paint = Paint::default();
        stroke_paint.anti_alias = true;
        stroke_paint.set_color(
            Color::from_rgba(1.0, 1.0, 1.0, (bg_alpha * 0.16).clamp(0.0, 0.22)).unwrap(),
        );
        let stroke = Stroke {
            width: 1.0,
            ..Default::default()
        };
        pixmap.stroke_path(&path, &stroke_paint, &stroke, Transform::identity(), None);
    } else if let Some(rect) = Rect::from_xywh(0.0, 0.0, w, h) {
        pixmap.fill_rect(rect, &fill, Transform::identity(), None);
    }
}

fn blend_glyph(pixmap: &mut Pixmap, bitmap: &[u8], gw: usize, gx: i32, gy: i32, color: Color) {
    if gw == 0 {
        return;
    }
    let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
    let data = pixmap.data_mut();
    // tiny_skia::Color channels are already normalized in 0.0..=1.0!
    let (cr, cg, cb, ca) = (color.red(), color.green(), color.blue(), color.alpha());
    let rows = bitmap.len() / gw;

    for py in 0..rows {
        let dy = gy + py as i32;
        if dy < 0 || dy >= ph {
            continue;
        }
        for px in 0..gw {
            let dx = gx + px as i32;
            if dx < 0 || dx >= pw {
                continue;
            }
            let cov = bitmap[py * gw + px] as f32 / 255.0;
            if cov <= 0.001 {
                continue;
            }
            let src_a = cov * ca;
            let inv_a = 1.0 - src_a;
            let idx = ((dy * pw + dx) * 4) as usize;

            // Premultiplied RGBA Porter-Duff "source-over"
            let dst_r = data[idx] as f32 / 255.0;
            let dst_g = data[idx + 1] as f32 / 255.0;
            let dst_b = data[idx + 2] as f32 / 255.0;
            let dst_a = data[idx + 3] as f32 / 255.0;

            let out_r = (cr * src_a + dst_r * inv_a).clamp(0.0, 1.0);
            let out_g = (cg * src_a + dst_g * inv_a).clamp(0.0, 1.0);
            let out_b = (cb * src_a + dst_b * inv_a).clamp(0.0, 1.0);
            let out_a = (src_a + dst_a * inv_a).clamp(0.0, 1.0);

            data[idx] = (out_r * 255.0 + 0.5) as u8;
            data[idx + 1] = (out_g * 255.0 + 0.5) as u8;
            data[idx + 2] = (out_b * 255.0 + 0.5) as u8;
            data[idx + 3] = (out_a * 255.0 + 0.5) as u8;
        }
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> tiny_skia::Path {
    let r = r.min(w * 0.5).min(h * 0.5);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish().unwrap()
}

fn draw_graph(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, samples: &[f64]) {
    if w < 8.0 || h < 8.0 {
        return;
    }
    // Inset dark background
    let mut bg = Paint::default();
    bg.anti_alias = true;
    bg.set_color(Color::from_rgba8(8, 10, 15, 190));
    let panel = rounded_rect_path(x, y, w, h, 4.0);
    pixmap.fill_path(&panel, &bg, FillRule::Winding, Transform::identity(), None);

    // Subtle 16.67ms (60 FPS) reference line
    const MAX_MS: f64 = 33.3;
    let ref_y = y + h - ((16.67 / MAX_MS) as f32) * (h - 4.0) - 2.0;
    let mut grid = Paint::default();
    grid.set_color(muted_color());
    grid.set_color(Color::from_rgba8(255, 255, 255, 28));
    if let Some(rect) = Rect::from_xywh(x + 2.0, ref_y, (w - 4.0).max(1.0), 1.0) {
        pixmap.fill_rect(rect, &grid, Transform::identity(), None);
    }

    if samples.len() < 2 {
        return;
    }

    let n = samples.len();
    let step_x = (w - 4.0) / (n - 1) as f32;
    let mut line_pb = PathBuilder::new();
    let mut fill_pb = PathBuilder::new();

    for (i, &ms) in samples.iter().enumerate() {
        let px = x + 2.0 + i as f32 * step_x;
        let frac = (ms / MAX_MS).clamp(0.0, 1.0) as f32;
        let py = y + h - 2.0 - frac * (h - 4.0);
        if i == 0 {
            line_pb.move_to(px, py);
            fill_pb.move_to(px, y + h - 2.0);
            fill_pb.line_to(px, py);
        } else {
            line_pb.line_to(px, py);
            fill_pb.line_to(px, py);
        }
    }
    fill_pb.line_to(x + 2.0 + (n - 1) as f32 * step_x, y + h - 2.0);
    fill_pb.close();

    let latest = *samples.last().unwrap_or(&0.0);
    let (r, g, b) = if latest < 16.7 {
        (74, 222, 128) // green
    } else if latest < 25.0 {
        (250, 204, 21) // amber
    } else {
        (248, 113, 113) // red
    };

    if let Some(fill_path) = fill_pb.finish() {
        let mut fill_paint = Paint::default();
        fill_paint.anti_alias = true;
        fill_paint.set_color(Color::from_rgba8(r, g, b, 45));
        pixmap.fill_path(&fill_path, &fill_paint, FillRule::Winding, Transform::identity(), None);
    }

    if let Some(line_path) = line_pb.finish() {
        let mut line_paint = Paint::default();
        line_paint.anti_alias = true;
        line_paint.set_color(Color::from_rgba8(r, g, b, 235));
        let stroke = Stroke {
            width: 1.6,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        pixmap.stroke_path(&line_path, &line_paint, &stroke, Transform::identity(), None);
    }
}
