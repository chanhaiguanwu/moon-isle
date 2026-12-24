use crate::actions::AppAction;
use chrono::{Datelike, Local, NaiveDate, Timelike};
use moonisle_core::config::{MacDeskConfig, WidgetItemConfig};
use moonisle_core::island_model::format_net_speed_short;
use moonisle_core::lunar::solar_to_lunar;
use moonisle_core::state::AppSnapshot;
use moonisle_gfx::canvas::{GlassCanvas, LiquidGlassStyle, PhosphorWeight, RectF};
use moonisle_gfx::device::{GpuDevice, TextAlign, TextWeight};
use moonisle_gfx::surface::{ComposedWindow, MouseButton, WindowEvent, WindowSpec};
use moonisle_gfx::theme::{Color, Theme};
use std::collections::{HashMap, HashSet};

pub const WIDGET_MARGIN: f32 = 12.0;

#[derive(Clone)]
pub enum WidgetHit {
    OpenGallery,
    OpenInspector(String),
    Action(AppAction),
}

pub fn widget_card_size(size: &str) -> (f32, f32) {
    match size {
        "wide" => (344.0, 164.0),
        "large" => (344.0, 344.0),
        _ => (164.0, 164.0),
    }
}

pub fn widget_win_size(size: &str) -> (i32, i32) {
    let (cw, ch) = widget_card_size(size);
    (
        (cw + WIDGET_MARGIN * 2.0).round() as i32,
        (ch + WIDGET_MARGIN * 2.0).round() as i32,
    )
}

pub fn resolve_widget_accent(accent: Option<&str>, theme: &Theme) -> Color {
    match accent {
        Some("blue") => Color::rgb_u8(10, 132, 255, 1.0),
        Some("purple") => Color::rgb_u8(191, 90, 242, 1.0),
        Some("orange") => Color::rgb_u8(255, 159, 10, 1.0),
        Some("green") => Color::rgb_u8(48, 209, 88, 1.0),
        Some("pink") => Color::rgb_u8(255, 55, 95, 1.0),
        Some("mono") => {
            if theme.dark {
                Color::rgba(0.95, 0.96, 0.99, 0.94)
            } else {
                Color::rgb_u8(44, 44, 48, 0.94)
            }
        }
        _ => theme.accent,
    }
}

fn default_tint_for_kind(kind: &str) -> Option<Color> {
    match kind {
        "weather" => Some(Color::rgb_u8(40, 128, 232, 1.0)),
        "note" => Some(Color::rgb_u8(245, 190, 42, 1.0)),
        "calendar" => Some(Color::rgb_u8(235, 72, 62, 1.0)),
        "ai_quota" => Some(Color::rgb_u8(152, 82, 238, 1.0)),
        "media" => Some(Color::rgb_u8(224, 58, 108, 1.0)),
        _ => None,
    }
}

struct WidgetWin {
    win: ComposedWindow,
    size_key: String,
    hovered: bool,
    hover_pos: Option<(f32, f32)>,
    dragging: bool,
    drag_offset: (f32, f32),
    hits: Vec<(RectF, WidgetHit)>,
}

/// Independent Per-Widget Wallpaper-Layer (`HWND_BOTTOM`) macOS 26 (Tahoe) Liquid Glass Desktop Deck!
/// Every widget is its own floating transparent window: drag anywhere independently with optional
/// grid & sibling edge snapping, hover micro-controls for Inspector/Gallery, and live editing.
pub struct WidgetsView {
    windows: HashMap<String, WidgetWin>,
    screen_w: i32,
    screen_h: i32,
    pub dirty: bool,
}

impl WidgetsView {
    pub fn new(screen_w: i32, screen_h: i32, _cfg: &MacDeskConfig) -> anyhow::Result<Self> {
        Ok(Self {
            windows: HashMap::new(),
            screen_w,
            screen_h,
            dirty: true,
        })
    }

    fn compute_default_positions(
        items: &[WidgetItemConfig],
        screen_w: i32,
        dpi: f32,
    ) -> HashMap<String, (i32, i32)> {
        let mut out = HashMap::new();
        let pad_right = (24.0 * dpi).round() as i32;
        let top_y = (56.0 * dpi).round() as i32;
        let gap = (16.0 * dpi).round() as i32;
        let col_w = (164.0 * dpi).round() as i32;
        let margin_px = (WIDGET_MARGIN * dpi).round() as i32;
        let full_w = col_w * 2 + gap;
        let base_x = (screen_w - full_w - pad_right).max(12);

        let mut y = top_y;
        let mut pending_col1 = false;
        let row_h_small = (164.0 * dpi).round() as i32;
        let row_h_large = (344.0 * dpi).round() as i32;

        for item in items {
            if let (Some(x), Some(yy)) = (item.x, item.y) {
                out.insert(item.id.clone(), (x, yy));
                continue;
            }
            match item.size.as_str() {
                "wide" => {
                    if pending_col1 {
                        y += row_h_small + gap;
                        pending_col1 = false;
                    }
                    out.insert(item.id.clone(), (base_x - margin_px, y - margin_px));
                    y += row_h_small + gap;
                }
                "large" => {
                    if pending_col1 {
                        y += row_h_small + gap;
                        pending_col1 = false;
                    }
                    out.insert(item.id.clone(), (base_x - margin_px, y - margin_px));
                    y += row_h_large + gap;
                }
                _ => {
                    if !pending_col1 {
                        out.insert(item.id.clone(), (base_x - margin_px, y - margin_px));
                        pending_col1 = true;
                    } else {
                        out.insert(
                            item.id.clone(),
                            (base_x + col_w + gap - margin_px, y - margin_px),
                        );
                        y += row_h_small + gap;
                        pending_col1 = false;
                    }
                }
            }
        }
        out
    }

    fn ensure_windows(&mut self, cfg: &MacDeskConfig) {
        let active_ids: HashSet<&str> = cfg.widgets.items.iter().map(|i| i.id.as_str()).collect();
        self.windows.retain(|id, _| active_ids.contains(id.as_str()));

        let dpi = self
            .windows
            .values()
            .next()
            .map(|w| w.win.dpi_scale.max(0.5))
            .unwrap_or(1.0);
        let defaults = Self::compute_default_positions(&cfg.widgets.items, self.screen_w, dpi);

        for item in &cfg.widgets.items {
            let (ww, wh) = widget_win_size(&item.size);
            let (dx, dy) = defaults
                .get(&item.id)
                .copied()
                .unwrap_or((self.screen_w - ww - 24, 56));
            let target_x = item.x.unwrap_or(dx);
            let target_y = item.y.unwrap_or(dy);

            if let Some(entry) = self.windows.get_mut(&item.id) {
                if entry.size_key != item.size {
                    entry.size_key = item.size.clone();
                    entry.win.set_bounds(target_x, target_y, ww, wh);
                } else if !entry.dragging && (entry.win.x != target_x || entry.win.y != target_y) {
                    entry.win.set_bounds(target_x, target_y, ww, wh);
                }
            } else {
                let title = format!("MoonIsle Widget {}", item.id);
                if let Ok(win) = ComposedWindow::new(
                    &title,
                    WindowSpec {
                        x: target_x,
                        y: target_y,
                        width: ww,
                        height: wh,
                        topmost: false,
                        no_activate: true,
                        accept_drops: false,
                        desktop_layer: true,
                    },
                ) {
                    moonisle_win32::windows::send_window_to_bottom(win.hwnd_isize());
                    self.windows.insert(
                        item.id.clone(),
                        WidgetWin {
                            win,
                            size_key: item.size.clone(),
                            hovered: false,
                            hover_pos: None,
                            dragging: false,
                            drag_offset: (0.0, 0.0),
                            hits: Vec::new(),
                        },
                    );
                }
            }
        }
    }

    pub fn handle_events(&mut self, cfg: &mut MacDeskConfig, actions: &mut Vec<AppAction>) {
        if !cfg.widgets.enabled {
            return;
        }
        let (mon, _) = moonisle_win32::windows::get_primary_monitor_rects();
        let snap_enabled = cfg.widgets.snap_to_grid;

        // Collect sibling window rects for magnetic edge alignment while dragging
        let sibling_rects: Vec<(String, i32, i32, i32, i32)> = self
            .windows
            .iter()
            .map(|(id, w)| {
                let s = w.win.dpi_scale.max(0.5);
                let pw = (w.win.width as f32 * s).round() as i32;
                let ph = (w.win.height as f32 * s).round() as i32;
                (id.clone(), w.win.x, w.win.y, pw, ph)
            })
            .collect();

        let ids: Vec<String> = cfg.widgets.items.iter().map(|i| i.id.clone()).collect();
        for id in ids {
            let Some(item_idx) = cfg.widgets.items.iter().position(|i| i.id == id) else {
                continue;
            };
            let locked = cfg.widgets.items[item_idx].locked;
            let Some(w) = self.windows.get_mut(&id) else {
                continue;
            };
            let events = w.win.drain_events();
            for ev in events {
                match ev {
                    WindowEvent::PointerMove { x, y } => {
                        w.hover_pos = Some((x, y));
                        if !w.hovered {
                            w.hovered = true;
                            self.dirty = true;
                        }
                        if w.dragging && !locked {
                            let (gx, gy) = moonisle_win32::windows::get_cursor_pos();
                            let scale = w.win.dpi_scale.max(0.5);
                            let pw = (w.win.width as f32 * scale).round() as i32;
                            let ph = (w.win.height as f32 * scale).round() as i32;
                            let max_x = (mon.right - pw + 8).max(mon.left);
                            let max_y = (mon.bottom - ph + 8).max(mon.top + 32);
                            let mut nx = (gx - (w.drag_offset.0 * scale).round() as i32)
                                .clamp(mon.left - 8, max_x);
                            let mut ny = (gy - (w.drag_offset.1 * scale).round() as i32)
                                .clamp(mon.top + 28, max_y);

                            if snap_enabled {
                                let grid = (16.0 * scale).round().max(8.0) as i32;
                                let snap_thresh = (10.0 * scale).round().max(6.0) as i32;
                                let mut snapped_x = false;
                                let mut snapped_y = false;

                                // Snap magnetically to sibling widget edges
                                for (sid, sx, sy, sw, sh) in &sibling_rects {
                                    if *sid == id {
                                        continue;
                                    }
                                    if !snapped_x {
                                        for cand in [*sx, *sx + *sw - pw, *sx + *sw, *sx - pw] {
                                            if (nx - cand).abs() <= snap_thresh {
                                                nx = cand;
                                                snapped_x = true;
                                                break;
                                            }
                                        }
                                    }
                                    if !snapped_y {
                                        for cand in [*sy, *sy + *sh - ph, *sy + *sh, *sy - ph] {
                                            if (ny - cand).abs() <= snap_thresh {
                                                ny = cand;
                                                snapped_y = true;
                                                break;
                                            }
                                        }
                                    }
                                }
                                if !snapped_x {
                                    nx = ((nx + grid / 2) / grid) * grid;
                                }
                                if !snapped_y {
                                    ny = ((ny + grid / 2) / grid) * grid;
                                }
                                nx = nx.clamp(mon.left - 8, max_x);
                                ny = ny.clamp(mon.top + 28, max_y);
                            }

                            w.win.set_bounds(nx, ny, w.win.width, w.win.height);
                            cfg.widgets.items[item_idx].x = Some(nx);
                            cfg.widgets.items[item_idx].y = Some(ny);
                        } else {
                            self.dirty = true;
                        }
                    }
                    WindowEvent::PointerLeave => {
                        w.hovered = false;
                        w.hover_pos = None;
                        self.dirty = true;
                    }
                    WindowEvent::PointerDown {
                        x,
                        y,
                        button: MouseButton::Left,
                    } => {
                        if let Some((_, hit)) = w.hits.iter().find(|(r, _)| r.contains(x, y)).cloned() {
                            match hit {
                                WidgetHit::OpenGallery => actions.push(AppAction::OpenWidgetGallery),
                                WidgetHit::OpenInspector(wid) => {
                                    actions.push(AppAction::OpenWidgetInspector(wid));
                                }
                                WidgetHit::Action(act) => actions.push(act),
                            }
                        } else if !locked {
                            w.dragging = true;
                            w.drag_offset = (x, y);
                        }
                    }
                    WindowEvent::PointerDown {
                        button: MouseButton::Right,
                        ..
                    } => {
                        actions.push(AppAction::OpenWidgetInspector(id.clone()));
                    }
                    WindowEvent::PointerUp {
                        button: MouseButton::Left,
                        ..
                    } => {
                        if w.dragging {
                            w.dragging = false;
                            actions.push(AppAction::SaveConfig);
                        }
                    }
                    WindowEvent::Deactivated => {
                        moonisle_win32::windows::send_window_to_bottom(w.win.hwnd_isize());
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn render(
        &mut self,
        gpu: &GpuDevice,
        cfg: &MacDeskConfig,
        snap: &AppSnapshot,
        theme: &Theme,
    ) {
        if !cfg.widgets.enabled {
            for w in self.windows.values_mut() {
                w.win.hide_and_release();
            }
            self.dirty = false;
            return;
        }

        // Update cached screen dimensions in case monitor layout changed
        let (mon, _) = moonisle_win32::windows::get_primary_monitor_rects();
        if mon.width() > 0 && mon.height() > 0 {
            self.screen_w = mon.width();
            self.screen_h = mon.height();
        }

        self.ensure_windows(cfg);

        let global_style = cfg.widgets.glass_style.as_str();
        let global_opacity = cfg.widgets.opacity;

        for item in &cfg.widgets.items {
            let Some(entry) = self.windows.get_mut(&item.id) else {
                continue;
            };
            let was_visible = entry.win.visible;
            entry.win.show();
            if !was_visible {
                moonisle_win32::windows::send_window_to_bottom(entry.win.hwnd_isize());
            }

            let (cw, ch) = widget_card_size(&item.size);
            let card = RectF::new(WIDGET_MARGIN, WIDGET_MARGIN, cw, ch);
            let hovered = entry.hovered;
            let hover_pos = entry.hover_pos;
            let mut hits: Vec<(RectF, WidgetHit)> = Vec::new();

            let _ = entry.win.render(gpu, |c: &mut GlassCanvas<'_>| {
                render_widget_card(
                    c,
                    item,
                    card,
                    snap,
                    theme,
                    global_style,
                    global_opacity,
                    true,
                    &mut hits,
                );

                // Minimalist floating hover micro-controls (completely invisible at rest!)
                if hovered {
                    let add_r = RectF::new(card.right() - 28.0, card.y + 8.0, 20.0, 20.0);
                    let cfg_r = RectF::new(add_r.x - 24.0, card.y + 8.0, 20.0, 20.0);
                    let white = Color::rgba(1.0, 1.0, 1.0, 0.96);
                    let pill_bg = Color::rgb_u8(16, 18, 26, 0.62);

                    let a_hov = hover_pos.is_some_and(|(hx, hy)| add_r.contains(hx, hy));
                    let c_hov = hover_pos.is_some_and(|(hx, hy)| cfg_r.contains(hx, hy));

                    c.fill_circle(
                        cfg_r.cx(),
                        cfg_r.cy(),
                        10.0,
                        if c_hov { theme.accent } else { pill_bg },
                    );
                    c.stroke_circle(cfg_r.cx(), cfg_r.cy(), 10.0, Color::rgba(1.0, 1.0, 1.0, 0.28), 0.7);
                    c.draw_phosphor_icon("gear", cfg_r.inset(4.5, 4.5), white, PhosphorWeight::Regular);

                    c.fill_circle(
                        add_r.cx(),
                        add_r.cy(),
                        10.0,
                        if a_hov { theme.accent } else { pill_bg },
                    );
                    c.stroke_circle(add_r.cx(), add_r.cy(), 10.0, Color::rgba(1.0, 1.0, 1.0, 0.28), 0.7);
                    c.draw_text(
                        "+",
                        RectF::new(add_r.x, add_r.y - 1.0, add_r.w, add_r.h),
                        13.5,
                        TextWeight::Bold,
                        white,
                        TextAlign::Center,
                    );

                    hits.push((cfg_r.inset(-2.0, -2.0), WidgetHit::OpenInspector(item.id.clone())));
                    hits.push((add_r.inset(-2.0, -2.0), WidgetHit::OpenGallery));

                    if item.locked {
                        let lock_r = RectF::new(card.x + 8.0, card.y + 8.0, 38.0, 18.0);
                        c.fill_rounded_rect(lock_r, 9.0, pill_bg);
                        c.draw_text("已锁定", lock_r, 9.0, TextWeight::SemiBold, white, TextAlign::Center);
                    }
                }
            });

            entry.hits = hits;
        }
        self.dirty = false;
    }
}

fn draw_legible_text(
    c: &GlassCanvas<'_>,
    text: &str,
    rect: RectF,
    size: f32,
    weight: TextWeight,
    color: Color,
    align: TextAlign,
    clear_glass: bool,
    dark: bool,
) {
    if clear_glass && dark {
        let shadow_r = RectF::new(rect.x, rect.y + 0.9, rect.w, rect.h);
        c.draw_text(
            text,
            shadow_r,
            size,
            weight,
            Color::rgba(0.0, 0.0, 0.0, 0.40),
            align,
        );
    }
    c.draw_text(text, rect, size, weight, color, align);
}

#[allow(clippy::too_many_arguments)]
pub fn render_widget_card(
    c: &GlassCanvas<'_>,
    item: &WidgetItemConfig,
    card: RectF,
    snap: &AppSnapshot,
    theme: &Theme,
    global_glass_style: &str,
    global_opacity: f32,
    interactive: bool,
    hits: &mut Vec<(RectF, WidgetHit)>,
) {
    let now = Local::now();
    let is_wide = card.w > 220.0 && card.h < 220.0;
    let is_large = card.w > 220.0 && card.h > 220.0;

    let style_str = item.glass_style.as_deref().unwrap_or(global_glass_style);
    let glass_style = LiquidGlassStyle::from_str_or_default(style_str);
    let opacity = item.opacity.unwrap_or(global_opacity).clamp(0.45, 1.25);
    let clear_glass = matches!(glass_style, LiquidGlassStyle::Clear);
    let accent = resolve_widget_accent(item.accent.as_deref(), theme);
    let tint = item
        .accent
        .as_deref()
        .map(|_| accent)
        .or_else(|| default_tint_for_kind(&item.kind));

    // Authentic macOS 26 (Tahoe) Liquid Glass Container
    c.draw_liquid_glass_26(card, 24.0, theme, glass_style, tint, opacity);

    let ink = if clear_glass && theme.dark {
        Color::rgba(1.0, 1.0, 1.0, 0.97)
    } else {
        theme.text
    };
    let ink_muted = if clear_glass && theme.dark {
        Color::rgba(1.0, 1.0, 1.0, 0.72)
    } else {
        theme.text_muted
    };

    match item.kind.as_str() {
        "analog_clock" => {
            let r = (card.w.min(card.h) * 0.41).max(40.0);
            let cx = card.cx();
            let cy = card.cy();
            // Translucent recessed dial face + rim
            c.fill_circle(
                cx,
                cy,
                r,
                if theme.dark {
                    Color::rgba(1.0, 1.0, 1.0, 0.08)
                } else {
                    Color::rgba(1.0, 1.0, 1.0, 0.36)
                },
            );
            c.stroke_circle(
                cx,
                cy,
                r,
                Color::rgba(1.0, 1.0, 1.0, if theme.dark { 0.30 } else { 0.65 }),
                1.1,
            );
            // 12 precision hour ticks
            for i in 0..12 {
                let ang = (i as f32 / 12.0) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                let major = i % 3 == 0;
                let r_in = r * if major { 0.76 } else { 0.84 };
                let r_out = r * 0.93;
                c.draw_line(
                    cx + ang.cos() * r_in,
                    cy + ang.sin() * r_in,
                    cx + ang.cos() * r_out,
                    cy + ang.sin() * r_out,
                    ink.with_alpha(if major { 0.88 } else { 0.42 }),
                    if major { 2.0 } else { 1.1 },
                );
            }
            // Subtle date pill inside right side of dial
            if r >= 54.0 {
                let d_rect = RectF::new(cx + r * 0.24, cy - 9.0, 26.0, 18.0);
                c.fill_rounded_rect(d_rect, 5.0, Color::rgba(1.0, 1.0, 1.0, if theme.dark { 0.14 } else { 0.55 }));
                c.draw_text(
                    &now.day().to_string(),
                    d_rect,
                    10.5,
                    TextWeight::Bold,
                    ink,
                    TextAlign::Center,
                );
            }
            let hr = (now.hour() % 12) as f32 + now.minute() as f32 / 60.0;
            let mn = now.minute() as f32 + now.second() as f32 / 60.0;
            let sc = now.second() as f32;
            let h_ang = (hr / 12.0) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
            let m_ang = (mn / 60.0) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
            let s_ang = (sc / 60.0) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
            c.draw_line(
                cx,
                cy,
                cx + h_ang.cos() * (r * 0.48),
                cy + h_ang.sin() * (r * 0.48),
                ink,
                3.2,
            );
            c.draw_line(
                cx,
                cy,
                cx + m_ang.cos() * (r * 0.72),
                cy + m_ang.sin() * (r * 0.72),
                ink,
                2.2,
            );
            c.draw_line(
                cx - s_ang.cos() * (r * 0.14),
                cy - s_ang.sin() * (r * 0.14),
                cx + s_ang.cos() * (r * 0.80),
                cy + s_ang.sin() * (r * 0.80),
                accent,
                1.3,
            );
            c.fill_circle(cx, cy, 4.0, ink);
            c.fill_circle(cx, cy, 2.0, accent);
            if is_wide {
                let wd = weekday_cn(now.weekday());
                draw_legible_text(
                    c,
                    wd,
                    RectF::new(card.x + 18.0, card.cy() - 24.0, 90.0, 20.0),
                    12.5,
                    TextWeight::SemiBold,
                    accent,
                    TextAlign::Left,
                    clear_glass,
                    theme.dark,
                );
                draw_legible_text(
                    c,
                    &now.format("%m月%d日").to_string(),
                    RectF::new(card.x + 18.0, card.cy() - 2.0, 100.0, 24.0),
                    16.0,
                    TextWeight::Bold,
                    ink,
                    TextAlign::Left,
                    clear_glass,
                    theme.dark,
                );
            }
        }
        "clock" => {
            let hm = now.format("%H:%M").to_string();
            let sec = now.format("%S").to_string();
            let wd = weekday_cn(now.weekday());
            let label = if item.title.is_empty() || item.title == "时钟" {
                wd
            } else {
                item.title.as_str()
            };
            draw_legible_text(
                c,
                label,
                RectF::new(card.x + 16.0, card.y + 16.0, card.w - 32.0, 20.0),
                12.0,
                TextWeight::SemiBold,
                accent,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            if is_large {
                let sec_p = now.second() as f32 / 60.0;
                c.draw_arc_ring(
                    card.cx(),
                    card.cy() - 10.0,
                    92.0,
                    5.0,
                    sec_p,
                    Color::rgba(1.0, 1.0, 1.0, if theme.dark { 0.14 } else { 0.35 }),
                    accent,
                );
                draw_legible_text(
                    c,
                    &hm,
                    RectF::new(card.x + 16.0, card.cy() - 48.0, card.w - 32.0, 64.0),
                    54.0,
                    TextWeight::Bold,
                    ink,
                    TextAlign::Center,
                    clear_glass,
                    theme.dark,
                );
                let lunar_txt = solar_to_lunar(now.date_naive())
                    .map(|l| format!("{} {}", l.month_name, l.short_label))
                    .unwrap_or_default();
                draw_legible_text(
                    c,
                    &format!("{}  {wd}  :{sec}", now.format("%Y年%m月%d日")),
                    RectF::new(card.x + 16.0, card.bottom() - 56.0, card.w - 32.0, 22.0),
                    13.0,
                    TextWeight::Medium,
                    ink_muted,
                    TextAlign::Center,
                    clear_glass,
                    theme.dark,
                );
                draw_legible_text(
                    c,
                    &lunar_txt,
                    RectF::new(card.x + 16.0, card.bottom() - 32.0, card.w - 32.0, 18.0),
                    12.0,
                    TextWeight::SemiBold,
                    accent,
                    TextAlign::Center,
                    clear_glass,
                    theme.dark,
                );
            } else {
                draw_legible_text(
                    c,
                    &hm,
                    RectF::new(card.x + 14.0, card.y + 42.0, card.w - 28.0, 60.0),
                    if is_wide { 50.0 } else { 38.0 },
                    TextWeight::Bold,
                    ink,
                    TextAlign::Left,
                    clear_glass,
                    theme.dark,
                );
                draw_legible_text(
                    c,
                    &format!("{}  :{sec}", now.format("%m月%d日")),
                    RectF::new(card.x + 16.0, card.bottom() - 34.0, card.w - 32.0, 20.0),
                    12.0,
                    TextWeight::Medium,
                    ink_muted,
                    TextAlign::Left,
                    clear_glass,
                    theme.dark,
                );
            }
        }
        "calendar" => {
            // Translucent red-tinted glass header capsule
            let hdr = RectF::new(card.x + 8.0, card.y + 8.0, card.w - 16.0, 28.0);
            c.fill_rounded_rect(hdr, 14.0, Color::rgb_u8(255, 69, 58, 0.72));
            c.draw_text(
                &format!("{}年{}月", now.year(), now.month()),
                hdr,
                12.0,
                TextWeight::Bold,
                Color::rgba(1.0, 1.0, 1.0, 0.98),
                TextAlign::Center,
            );
            if is_large {
                let grid_x = card.x + 14.0;
                let grid_y = hdr.bottom() + 14.0;
                let col_w = (card.w - 28.0) / 7.0;
                let headers = ["一", "二", "三", "四", "五", "六", "日"];
                for (i, h) in headers.iter().enumerate() {
                    c.draw_text(
                        h,
                        RectF::new(grid_x + i as f32 * col_w, grid_y, col_w, 20.0),
                        11.0,
                        TextWeight::SemiBold,
                        if i >= 5 { Color::rgb_u8(255, 95, 87, 0.92) } else { ink_muted },
                        TextAlign::Center,
                    );
                }
                let first = NaiveDate::from_ymd_opt(now.year(), now.month(), 1).unwrap_or(now.date_naive());
                let offset = first.weekday().num_days_from_monday() as usize;
                let days_in_month = days_in_month(now.year(), now.month());
                let row_h = 38.0;
                let today_d = now.day();
                for d in 1..=days_in_month {
                    let slot = offset + (d - 1) as usize;
                    let col = slot % 7;
                    let row = slot / 7;
                    let cell = RectF::new(
                        grid_x + col as f32 * col_w,
                        grid_y + 24.0 + row as f32 * row_h,
                        col_w,
                        row_h,
                    );
                    if d == today_d {
                        c.fill_circle(cell.cx(), cell.cy(), 14.5, Color::rgb_u8(255, 69, 58, 0.92));
                        c.draw_text(
                            &d.to_string(),
                            cell,
                            13.0,
                            TextWeight::Bold,
                            Color::rgba(1.0, 1.0, 1.0, 1.0),
                            TextAlign::Center,
                        );
                    } else {
                        c.draw_text(
                            &d.to_string(),
                            cell,
                            12.5,
                            TextWeight::Medium,
                            ink,
                            TextAlign::Center,
                        );
                    }
                }
                let lunar_txt = solar_to_lunar(now.date_naive())
                    .map(|l| format!("农历 {} {}", l.month_name, l.short_label))
                    .unwrap_or_default();
                draw_legible_text(
                    c,
                    &lunar_txt,
                    RectF::new(card.x + 14.0, card.bottom() - 32.0, card.w - 28.0, 20.0),
                    12.0,
                    TextWeight::SemiBold,
                    accent,
                    TextAlign::Center,
                    clear_glass,
                    theme.dark,
                );
            } else {
                draw_legible_text(
                    c,
                    &now.day().to_string(),
                    RectF::new(card.x + 10.0, card.y + 42.0, card.w - 20.0, 68.0),
                    54.0,
                    TextWeight::Bold,
                    ink,
                    TextAlign::Center,
                    clear_glass,
                    theme.dark,
                );
                let lunar_txt = solar_to_lunar(now.date_naive())
                    .map(|l| format!("{} {}", l.month_name, l.short_label))
                    .unwrap_or_default();
                draw_legible_text(
                    c,
                    &lunar_txt,
                    RectF::new(card.x + 10.0, card.bottom() - 34.0, card.w - 20.0, 20.0),
                    12.0,
                    TextWeight::SemiBold,
                    Color::rgb_u8(255, 95, 87, 0.96),
                    TextAlign::Center,
                    clear_glass,
                    theme.dark,
                );
            }
        }
        "stats" => {
            draw_legible_text(
                c,
                if item.title.is_empty() { "系统性能" } else { &item.title },
                RectF::new(card.x + 16.0, card.y + 13.0, 120.0, 18.0),
                12.0,
                TextWeight::SemiBold,
                ink_muted,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            draw_legible_text(
                c,
                &format!("{:.1} MB", snap.stats.process_mem_mb),
                RectF::new(card.right() - 88.0, card.y + 13.0, 72.0, 18.0),
                11.0,
                TextWeight::Bold,
                theme.success,
                TextAlign::Right,
                clear_glass,
                theme.dark,
            );
            let track = Color::rgba(1.0, 1.0, 1.0, if theme.dark { 0.16 } else { 0.36 });
            if is_wide || is_large {
                let cy = if is_large { card.y + 124.0 } else { card.cy() + 6.0 };
                let rad = if is_large { 34.0 } else { 28.0 };
                let xs = [card.x + 64.0, card.cx(), card.right() - 64.0];

                c.draw_arc_ring(xs[0], cy, rad, 5.5, snap.stats.cpu_pct as f32 / 100.0, track, accent);
                draw_legible_text(c, &format!("{}%", snap.stats.cpu_pct), RectF::new(xs[0] - rad, cy - 11.0, rad * 2.0, 22.0), 13.0, TextWeight::Bold, ink, TextAlign::Center, clear_glass, theme.dark);
                draw_legible_text(c, "CPU", RectF::new(xs[0] - rad, cy + rad + 6.0, rad * 2.0, 16.0), 10.5, TextWeight::Medium, ink_muted, TextAlign::Center, clear_glass, theme.dark);

                c.draw_arc_ring(xs[1], cy, rad, 5.5, snap.stats.ram_pct as f32 / 100.0, track, theme.purple);
                draw_legible_text(c, &format!("{}%", snap.stats.ram_pct), RectF::new(xs[1] - rad, cy - 11.0, rad * 2.0, 22.0), 13.0, TextWeight::Bold, ink, TextAlign::Center, clear_glass, theme.dark);
                draw_legible_text(c, "内存", RectF::new(xs[1] - rad, cy + rad + 6.0, rad * 2.0, 16.0), 10.5, TextWeight::Medium, ink_muted, TextAlign::Center, clear_glass, theme.dark);

                let net_p = ((snap.stats.net_rx_bps as f32) / (10.0 * 1024.0 * 1024.0)).clamp(0.05, 1.0);
                c.draw_arc_ring(xs[2], cy, rad, 5.5, net_p, track, theme.success);
                draw_legible_text(c, &format_net_speed_short(snap.stats.net_rx_bps), RectF::new(xs[2] - rad - 4.0, cy - 11.0, rad * 2.0 + 8.0, 22.0), 11.0, TextWeight::Bold, ink, TextAlign::Center, clear_glass, theme.dark);
                draw_legible_text(c, "下行", RectF::new(xs[2] - rad, cy + rad + 6.0, rad * 2.0, 16.0), 10.5, TextWeight::Medium, ink_muted, TextAlign::Center, clear_glass, theme.dark);

                if is_large {
                    let row_y = card.bottom() - 104.0;
                    let pill_w = (card.w - 44.0) * 0.5;
                    let p1 = RectF::new(card.x + 16.0, row_y, pill_w, 42.0);
                    let p2 = RectF::new(p1.right() + 12.0, row_y, pill_w, 42.0);
                    let p_bg = Color::rgba(1.0, 1.0, 1.0, if theme.dark { 0.08 } else { 0.34 });
                    c.fill_rounded_rect(p1, 14.0, p_bg);
                    c.fill_rounded_rect(p2, 14.0, p_bg);
                    let bat_txt = if snap.stats.has_battery {
                        format!("{}%{}", snap.stats.battery_pct, if snap.stats.battery_charging { " · 充电" } else { "" })
                    } else {
                        "外接电源".into()
                    };
                    draw_legible_text(c, "电池状态", RectF::new(p1.x + 12.0, p1.y + 6.0, p1.w - 24.0, 14.0), 10.0, TextWeight::Medium, ink_muted, TextAlign::Left, clear_glass, theme.dark);
                    draw_legible_text(c, &bat_txt, RectF::new(p1.x + 12.0, p1.y + 20.0, p1.w - 24.0, 18.0), 12.5, TextWeight::Bold, ink, TextAlign::Left, clear_glass, theme.dark);
                    draw_legible_text(c, "上行速率", RectF::new(p2.x + 12.0, p2.y + 6.0, p2.w - 24.0, 14.0), 10.0, TextWeight::Medium, ink_muted, TextAlign::Left, clear_glass, theme.dark);
                    draw_legible_text(c, &format_net_speed_short(snap.stats.net_tx_bps), RectF::new(p2.x + 12.0, p2.y + 20.0, p2.w - 24.0, 18.0), 12.5, TextWeight::Bold, ink, TextAlign::Left, clear_glass, theme.dark);
                }
            } else {
                let cy = card.cy() + 2.0;
                c.draw_arc_ring(card.cx(), cy, 34.0, 6.0, snap.stats.cpu_pct as f32 / 100.0, track, accent);
                draw_legible_text(c, &format!("{}%", snap.stats.cpu_pct), RectF::new(card.x, cy - 11.0, card.w, 22.0), 15.0, TextWeight::Bold, ink, TextAlign::Center, clear_glass, theme.dark);
                draw_legible_text(c, &format!("RAM {}%", snap.stats.ram_pct), RectF::new(card.x, card.bottom() - 28.0, card.w, 16.0), 11.0, TextWeight::Medium, ink_muted, TextAlign::Center, clear_glass, theme.dark);
            }
        }
        "media" => {
            let has_lyric = !snap.media.lyric_cur.is_empty();
            c.draw_phosphor_icon(
                "music-notes",
                RectF::new(card.x + 16.0, card.y + 15.0, 14.0, 14.0),
                accent,
                PhosphorWeight::Fill,
            );
            let header = if has_lyric && !snap.media.artist.is_empty() {
                format!("正在播放 · {}", snap.media.artist)
            } else {
                "正在播放".to_string()
            };
            draw_legible_text(
                c,
                &header,
                RectF::new(card.x + 35.0, card.y + 13.0, card.w - 52.0, 18.0),
                11.0,
                TextWeight::SemiBold,
                accent,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            let title = if snap.media.title.is_empty() { "暂无媒体播放" } else { &snap.media.title };
            let artist = if snap.media.artist.is_empty() { "打开音乐应用自动联动" } else { &snap.media.artist };
            draw_legible_text(
                c,
                title,
                RectF::new(card.x + 16.0, card.y + 40.0, card.w - 32.0, 26.0),
                if is_large { 20.0 } else { 15.0 },
                TextWeight::Bold,
                ink,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            let sub = if has_lyric { &snap.media.lyric_cur } else { artist };
            draw_legible_text(
                c,
                sub,
                RectF::new(card.x + 16.0, card.y + if is_large { 72.0 } else { 66.0 }, card.w - 32.0, 20.0),
                12.0,
                TextWeight::Normal,
                ink_muted,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            if is_large && !snap.media.lyric_next.is_empty() {
                draw_legible_text(
                    c,
                    &snap.media.lyric_next,
                    RectF::new(card.x + 16.0, card.y + 98.0, card.w - 32.0, 20.0),
                    11.5,
                    TextWeight::Normal,
                    ink_muted.with_alpha(0.65),
                    TextAlign::Left,
                    clear_glass,
                    theme.dark,
                );
            }
            if snap.media.dur_sec > 1.0 {
                let ratio = (snap.media.pos_sec / snap.media.dur_sec).clamp(0.0, 1.0) as f32;
                let bar = RectF::new(card.x + 16.0, card.bottom() - 56.0, card.w - 32.0, 4.0);
                c.fill_rounded_rect(bar, 2.0, Color::rgba(1.0, 1.0, 1.0, 0.16));
                c.fill_rounded_rect(RectF::new(bar.x, bar.y, (bar.w * ratio).max(4.0), bar.h), 2.0, accent);
            }

            let by = card.bottom() - 42.0;
            let cx = card.cx();
            let b_prev = RectF::new(cx - 56.0, by, 32.0, 30.0);
            let b_play = RectF::new(cx - 18.0, by, 36.0, 30.0);
            let b_next = RectF::new(cx + 24.0, by, 32.0, 30.0);
            for (r, kind, act) in [
                (b_prev, "prev", "prev"),
                (b_play, if snap.media.playing { "pause" } else { "play" }, "toggle"),
                (b_next, "next", "next"),
            ] {
                c.fill_rounded_rect(r, 15.0, Color::rgba(1.0, 1.0, 1.0, if theme.dark { 0.14 } else { 0.42 }));
                c.draw_transport_icon(kind, r.inset(3.0, 3.0), ink);
                if interactive {
                    hits.push((r, WidgetHit::Action(AppAction::MediaControl(act))));
                }
            }
        }
        "ai_quota" => {
            c.draw_phosphor_icon(
                "sparkle",
                RectF::new(card.x + 16.0, card.y + 15.0, 14.0, 14.0),
                accent,
                PhosphorWeight::Fill,
            );
            draw_legible_text(
                c,
                if item.title.is_empty() { "AI 额度监控" } else { &item.title },
                RectF::new(card.x + 35.0, card.y + 13.0, card.w - 52.0, 18.0),
                12.0,
                TextWeight::SemiBold,
                accent,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            draw_legible_text(
                c,
                &snap.ai_quota.compact_text,
                RectF::new(card.x + 16.0, card.y + 42.0, card.w - 32.0, 28.0),
                if is_large { 26.0 } else { 18.0 },
                TextWeight::Bold,
                if snap.ai_quota.is_low { theme.danger } else { ink },
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            c.draw_text_ex(
                &snap.ai_quota.summary_line,
                RectF::new(card.x + 16.0, card.y + if is_large { 82.0 } else { 74.0 }, card.w - 32.0, card.h - 112.0),
                11.0,
                TextWeight::Normal,
                ink_muted,
                TextAlign::Left,
                true,
                false,
            );
            let pct = snap.ai_quota.primary_pct.unwrap_or(0) as f32 / 100.0;
            let bar = RectF::new(card.x + 16.0, card.bottom() - 22.0, card.w - 32.0, 6.0);
            c.fill_rounded_rect(bar, 3.0, Color::rgba(1.0, 1.0, 1.0, if theme.dark { 0.14 } else { 0.34 }));
            c.fill_rounded_rect(
                RectF::new(bar.x, bar.y, (bar.w * pct.clamp(0.0, 1.0)).max(6.0), bar.h),
                3.0,
                if snap.ai_quota.is_low { theme.danger } else { accent },
            );
        }
        "countdown" => {
            let target_str = if item.subtitle.is_empty() { "2027-01-01" } else { &item.subtitle };
            let title = if item.title.is_empty() { "2027 元旦" } else { &item.title };
            let days = NaiveDate::parse_from_str(target_str, "%Y-%m-%d")
                .map(|d| (d - now.date_naive()).num_days())
                .unwrap_or(30);
            let prefix = if days >= 0 { "还有" } else { "已过" };
            draw_legible_text(
                c,
                &format!("倒数日 · {prefix}"),
                RectF::new(card.x + 16.0, card.y + 15.0, card.w - 32.0, 18.0),
                11.5,
                TextWeight::SemiBold,
                accent,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            draw_legible_text(
                c,
                &format!("{} 天", days.abs()),
                RectF::new(card.x + 16.0, card.y + 44.0, card.w - 32.0, 54.0),
                if is_wide || is_large { 44.0 } else { 36.0 },
                TextWeight::Bold,
                ink,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            draw_legible_text(
                c,
                &format!("{title} · {target_str}"),
                RectF::new(card.x + 16.0, card.bottom() - 34.0, card.w - 32.0, 20.0),
                11.5,
                TextWeight::Medium,
                ink_muted,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
        }
        "todo" => {
            let title = if item.title.is_empty() { "今日待办" } else { &item.title };
            let lines: Vec<&str> = if item.subtitle.is_empty() {
                vec!["检查今日 AI 任务进度", "整理代码与提交", "喝水休息 5 分钟"]
            } else {
                item.subtitle.lines().filter(|s| !s.trim().is_empty()).collect()
            };
            let max_rows = if is_large { 8 } else { 3 };
            let done_cnt = lines
                .iter()
                .take(max_rows)
                .enumerate()
                .filter(|(i, _)| (item.checked_mask & (1 << i)) != 0)
                .count();
            draw_legible_text(
                c,
                title,
                RectF::new(card.x + 16.0, card.y + 13.0, card.w - 76.0, 18.0),
                12.5,
                TextWeight::Bold,
                accent,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            let badge_r = RectF::new(card.right() - 56.0, card.y + 12.0, 40.0, 18.0);
            c.fill_rounded_rect(badge_r, 9.0, accent.with_alpha(0.22));
            c.draw_text(
                &format!("{done_cnt}/{}", lines.len().min(max_rows)),
                badge_r,
                10.0,
                TextWeight::SemiBold,
                ink,
                TextAlign::Center,
            );
            for (idx, line) in lines.iter().take(max_rows).enumerate() {
                let row = RectF::new(card.x + 14.0, card.y + 40.0 + idx as f32 * 32.0, card.w - 28.0, 26.0);
                let done = (item.checked_mask & (1 << idx)) != 0;
                c.fill_circle(
                    row.x + 9.0,
                    row.cy(),
                    7.5,
                    if done { accent } else { Color::rgba(1.0, 1.0, 1.0, if theme.dark { 0.14 } else { 0.42 }) },
                );
                if done {
                    c.draw_phosphor_icon(
                        "check",
                        RectF::new(row.x + 3.5, row.cy() - 5.5, 11.0, 11.0),
                        Color::rgba(1.0, 1.0, 1.0, 0.98),
                        PhosphorWeight::Regular,
                    );
                }
                c.draw_text_ex(
                    line,
                    RectF::new(row.x + 24.0, row.y, row.w - 26.0, row.h),
                    12.0,
                    TextWeight::Medium,
                    if done { ink_muted.with_alpha(0.55) } else { ink },
                    TextAlign::Left,
                    false,
                    true,
                );
                if interactive {
                    hits.push((
                        row,
                        WidgetHit::Action(AppAction::WidgetToggleTodo {
                            id: item.id.clone(),
                            bit: idx as u32,
                        }),
                    ));
                }
            }
        }
        "note" => {
            let hdr = RectF::new(card.x + 8.0, card.y + 8.0, card.w - 16.0, 28.0);
            c.fill_rounded_rect(hdr, 14.0, Color::rgb_u8(245, 194, 48, 0.72));
            let title = if item.title.is_empty() { "桌面备忘录" } else { &item.title };
            c.draw_text(
                title,
                hdr.inset(12.0, 0.0),
                12.0,
                TextWeight::Bold,
                Color::rgb_u8(38, 28, 6, 0.96),
                TextAlign::Left,
            );
            let body = if item.subtitle.is_empty() {
                "macOS 26 液态玻璃桌面\n右键任意卡片即可编辑标题、内容与材质"
            } else {
                &item.subtitle
            };
            c.draw_text_ex(
                body,
                RectF::new(card.x + 16.0, card.y + 44.0, card.w - 32.0, card.h - 56.0),
                12.0,
                TextWeight::Normal,
                ink,
                TextAlign::Left,
                true,
                false,
            );
        }
        _ => {
            // weather (translucent sky-tinted macOS 26 Liquid Glass)
            let w = &snap.weather;
            let city = if w.loaded && !w.city.is_empty() {
                w.city.as_str()
            } else if item.title.is_empty() {
                "北京"
            } else {
                &item.title
            };
            draw_legible_text(
                c,
                city,
                RectF::new(card.x + 16.0, card.y + 15.0, card.w - 32.0, 20.0),
                13.0,
                TextWeight::SemiBold,
                ink,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            let w_icon = if w.loaded {
                moonisle_win32::weather::wmo_icon_name(w.wmo_code, w.is_day)
            } else {
                "sun"
            };
            let w_icon_col = if w.loaded && w.wmo_code != 0 {
                Color::rgb_u8(130, 195, 255, 0.98)
            } else {
                Color::rgb_u8(255, 214, 10, 0.98)
            };
            c.draw_phosphor_icon(
                w_icon,
                RectF::new(card.x + 16.0, card.y + 48.0, 34.0, 34.0),
                w_icon_col,
                PhosphorWeight::Regular,
            );
            let temp_str = if w.loaded {
                format!("{:.0}°", w.temp_c.round())
            } else {
                "--°".into()
            };
            draw_legible_text(
                c,
                &temp_str,
                RectF::new(card.x + 58.0, card.y + 46.0, card.w - 74.0, 38.0),
                28.0,
                TextWeight::Bold,
                ink,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
            let desc = if w.loaded {
                format!(
                    "{} · {:.0}° / {:.0}°",
                    w.condition,
                    w.low_c.round(),
                    w.high_c.round()
                )
            } else if item.subtitle.is_empty() {
                "正在获取实时天气…".into()
            } else {
                item.subtitle.clone()
            };
            draw_legible_text(
                c,
                &desc,
                RectF::new(card.x + 16.0, card.bottom() - 34.0, card.w - 32.0, 20.0),
                11.0,
                TextWeight::Medium,
                ink_muted,
                TextAlign::Left,
                clear_glass,
                theme.dark,
            );
        }
    }
}

fn weekday_cn(w: chrono::Weekday) -> &'static str {
    match w {
        chrono::Weekday::Mon => "星期一",
        chrono::Weekday::Tue => "星期二",
        chrono::Weekday::Wed => "星期三",
        chrono::Weekday::Thu => "星期四",
        chrono::Weekday::Fri => "星期五",
        chrono::Weekday::Sat => "星期六",
        chrono::Weekday::Sun => "星期日",
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    match (NaiveDate::from_ymd_opt(ny, nm, 1), NaiveDate::from_ymd_opt(year, month, 1)) {
        (Some(next), Some(cur)) => (next - cur).num_days().max(28) as u32,
        _ => 30,
    }
}
