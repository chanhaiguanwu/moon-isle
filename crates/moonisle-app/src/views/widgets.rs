use crate::actions::AppAction;
use chrono::{Datelike, Local, NaiveDate};
use moonisle_core::config::{MacDeskConfig, WidgetItemConfig};
use moonisle_core::island_model::format_net_speed_short;
use moonisle_core::lunar::solar_to_lunar;
use moonisle_core::state::AppSnapshot;
use moonisle_gfx::canvas::{GlassCanvas, RectF};
use moonisle_gfx::device::{GpuDevice, TextAlign, TextWeight};
use moonisle_gfx::surface::{ComposedWindow, MouseButton, WindowEvent, WindowSpec};
use moonisle_gfx::theme::{Color, Theme};

#[derive(Clone)]
pub enum WidgetHit {
    OpenGallery,
    ToggleEdit,
    Action(AppAction),
}

/// Fully Customizable Wallpaper-Layer (`HWND_BOTTOM`) 2-Column macOS Widget Deck!
/// Supports 1x1 & 2x1 dynamic grid packing across 9 widget kinds, hover toolbar (+ 添加组件 / 拖拽 / 编辑),
/// in-place Edit Mode (reorder ↑↓, resize 1x1↔2x1, delete ×), interactive Todo checkboxes & Media controls.
pub struct WidgetsView {
    pub win: ComposedWindow,
    pub editing: bool,
    hovered: bool,
    hover_pos: Option<(f32, f32)>,
    dragging: bool,
    drag_offset: (f32, f32),
    hits: Vec<(RectF, WidgetHit)>,
    cur_h: i32,
    pub dirty: bool,
}

impl WidgetsView {
    const W: i32 = 344;

    pub fn new(screen_w: i32, cfg: &MacDeskConfig) -> anyhow::Result<Self> {
        let x = cfg.widgets.x.unwrap_or(screen_w - Self::W - 22);
        let y = cfg.widgets.y.unwrap_or(52);
        let win = ComposedWindow::new(
            "MacDesk Widgets",
            WindowSpec {
                x,
                y,
                width: Self::W,
                height: 460,
                topmost: false,
                no_activate: true,
                accept_drops: false,
                desktop_layer: true,
            },
        )?;
        Ok(Self {
            win,
            editing: false,
            hovered: false,
            hover_pos: None,
            dragging: false,
            drag_offset: (0.0, 0.0),
            hits: Vec::new(),
            cur_h: 460,
            dirty: true,
        })
    }

    pub fn handle_events(&mut self, cfg: &mut MacDeskConfig, actions: &mut Vec<AppAction>) {
        for ev in self.win.drain_events() {
            match ev {
                WindowEvent::PointerMove { x, y } => {
                    self.hover_pos = Some((x, y));
                    if !self.hovered {
                        self.hovered = true;
                        self.dirty = true;
                    }
                    if self.dragging {
                        let (gx, gy) = moonisle_win32::windows::get_cursor_pos();
                        let (mon, _) = moonisle_win32::windows::get_primary_monitor_rects();
                        let scale = self.win.dpi_scale.max(0.5);
                        let phys_w = (Self::W as f32 * scale).round() as i32;
                        let max_x = (mon.right - phys_w - 4).max(mon.left + 4);
                        let max_y = (mon.bottom - 140).max(mon.top + 38);
                        let nx = (gx - (self.drag_offset.0 * scale).round() as i32)
                            .clamp(mon.left + 4, max_x);
                        let ny = (gy - (self.drag_offset.1 * scale).round() as i32)
                            .clamp(mon.top + 36, max_y);
                        self.win.set_bounds(nx, ny, Self::W, self.cur_h);
                        cfg.widgets.x = Some(nx);
                        cfg.widgets.y = Some(ny);
                    }
                }
                WindowEvent::PointerLeave => {
                    self.hovered = false;
                    self.hover_pos = None;
                    self.dirty = true;
                }
                WindowEvent::PointerDown {
                    x,
                    y,
                    button: MouseButton::Left,
                } => {
                    if let Some((_, hit)) = self.hits.iter().find(|(r, _)| r.contains(x, y)).cloned()
                    {
                        match hit {
                            WidgetHit::OpenGallery => actions.push(AppAction::OpenWidgetGallery),
                            WidgetHit::ToggleEdit => {
                                self.editing = !self.editing;
                                self.dirty = true;
                            }
                            WidgetHit::Action(act) => actions.push(act),
                        }
                    } else {
                        self.dragging = true;
                        self.drag_offset = (x, y);
                    }
                }
                WindowEvent::PointerDown {
                    button: MouseButton::Right,
                    ..
                } => {
                    actions.push(AppAction::OpenWidgetGallery);
                }
                WindowEvent::PointerUp {
                    button: MouseButton::Left,
                    ..
                } => {
                    if self.dragging {
                        self.dragging = false;
                        actions.push(AppAction::SaveConfig);
                    }
                }
                WindowEvent::Deactivated => {
                    moonisle_win32::windows::send_window_to_bottom(self.win.hwnd_isize());
                }
                _ => {}
            }
        }
    }

    fn compute_grid_rects(items: &[WidgetItemConfig]) -> (Vec<RectF>, f32) {
        let pad_x = 10.0;
        let gap = 12.0;
        let full_w = Self::W as f32 - pad_x * 2.0;
        let half_w = (full_w - gap) * 0.5;
        let small_h = 138.0;
        let wide_h = 120.0;

        let mut rects = Vec::with_capacity(items.len());
        let mut y = 36.0; // leave 30px top hover toolbar
        let mut pending_col1 = false;

        for item in items {
            let is_wide = item.size == "wide";
            if is_wide {
                if pending_col1 {
                    y += small_h + gap;
                    pending_col1 = false;
                }
                rects.push(RectF::new(pad_x, y, full_w, wide_h));
                y += wide_h + gap;
            } else if !pending_col1 {
                rects.push(RectF::new(pad_x, y, half_w, small_h));
                pending_col1 = true;
            } else {
                rects.push(RectF::new(pad_x + half_w + gap, y, half_w, small_h));
                y += small_h + gap;
                pending_col1 = false;
            }
        }
        if pending_col1 {
            y += small_h + gap;
        }
        let total_h = (y + 10.0).clamp(180.0, 860.0);
        (rects, total_h)
    }

    pub fn render(
        &mut self,
        gpu: &GpuDevice,
        cfg: &MacDeskConfig,
        snap: &AppSnapshot,
        theme: &Theme,
    ) {
        if !cfg.widgets.enabled {
            self.win.hide_and_release();
            self.dirty = false;
            return;
        }

        let items = &cfg.widgets.items;
        let (card_rects, total_h) = Self::compute_grid_rects(items);
        let new_h = total_h.round() as i32;
        if (new_h - self.cur_h).abs() >= 2 {
            self.cur_h = new_h;
            let x = cfg.widgets.x.unwrap_or(self.win.x);
            let y = cfg.widgets.y.unwrap_or(self.win.y);
            self.win.set_bounds(x, y, Self::W, self.cur_h);
        }

        let was_visible = self.win.visible;
        self.win.show();
        if !was_visible {
            moonisle_win32::windows::send_window_to_bottom(self.win.hwnd_isize());
        }

        let show_toolbar = self.hovered || self.editing || items.is_empty();
        let editing = self.editing;
        let hover_pos = self.hover_pos;
        let mut hits: Vec<(RectF, WidgetHit)> = Vec::new();
        let w = Self::W as f32;

        let _ = self.win.render(gpu, |c: &mut GlassCanvas<'_>| {
            // Top Hover Control Strip: [+ 添加组件]  [── drag pill ──]  [编辑 / 完成]
            if show_toolbar {
                let add_r = RectF::new(10.0, 5.0, 84.0, 22.0);
                let edit_r = RectF::new(w - 66.0, 5.0, 56.0, 22.0);
                let pill_r = RectF::new((w - 52.0) * 0.5, 13.0, 52.0, 5.0);

                let hov_add = hover_pos.is_some_and(|(x, y)| add_r.contains(x, y));
                let hov_ed = hover_pos.is_some_and(|(x, y)| edit_r.contains(x, y));
                let bar_bg = Color::rgb_u8(20, 24, 34, 0.78);
                let white = Color::rgba(1.0, 1.0, 1.0, 0.96);

                c.fill_rounded_rect(add_r, 11.0, if hov_add { theme.accent } else { bar_bg });
                c.stroke_rounded_rect(add_r, 11.0, Color::rgba(1.0, 1.0, 1.0, 0.28), 0.8);
                c.draw_text("+ 添加组件", add_r, 10.5, TextWeight::SemiBold, white, TextAlign::Center);
                hits.push((add_r, WidgetHit::OpenGallery));

                c.fill_rounded_rect(pill_r, 2.5, Color::rgba(1.0, 1.0, 1.0, 0.60));

                c.fill_rounded_rect(
                    edit_r,
                    11.0,
                    if editing || hov_ed { theme.accent } else { bar_bg },
                );
                c.stroke_rounded_rect(edit_r, 11.0, Color::rgba(1.0, 1.0, 1.0, 0.28), 0.8);
                c.draw_text(
                    if editing { "完成" } else { "编辑" },
                    edit_r,
                    10.5,
                    TextWeight::SemiBold,
                    white,
                    TextAlign::Center,
                );
                hits.push((edit_r, WidgetHit::ToggleEdit));
            }

            if items.is_empty() {
                let empty = RectF::new(10.0, 38.0, w - 20.0, 120.0);
                c.draw_liquid_glass(empty, 22.0, theme, false);
                c.draw_text(
                    "暂无桌面小组件\n点击左上角「+ 添加组件」自由定制",
                    empty,
                    12.5,
                    TextWeight::Medium,
                    theme.text_muted,
                    TextAlign::Center,
                );
                hits.push((empty, WidgetHit::OpenGallery));
                return;
            }

            for (item, rect) in items.iter().zip(card_rects.into_iter()) {
                render_widget_card(c, item, rect, snap, theme, editing, &mut hits);

                // In-place macOS Edit Mode controls: × Delete | 1x1↔2x1 Resize | ↑ ↓ Reorder
                if editing {
                    let bar = RectF::new(rect.x + 6.0, rect.y + 6.0, rect.w - 12.0, 22.0);
                    c.fill_rounded_rect(bar, 11.0, Color::rgb_u8(12, 14, 22, 0.72));
                    let white = Color::rgba(1.0, 1.0, 1.0, 0.96);

                    let del_r = RectF::new(bar.x + 2.0, bar.y + 1.0, 20.0, 20.0);
                    c.fill_circle(del_r.cx(), del_r.cy(), 9.0, theme.danger);
                    c.draw_text("×", del_r, 12.0, TextWeight::Bold, white, TextAlign::Center);
                    hits.push((del_r.inset(-2.0, -2.0), WidgetHit::Action(AppAction::WidgetRemove(item.id.clone()))));

                    let sz_r = RectF::new(bar.cx() - 26.0, bar.y + 2.0, 52.0, 18.0);
                    c.fill_rounded_rect(sz_r, 9.0, Color::rgba(1.0, 1.0, 1.0, 0.18));
                    c.draw_text(
                        if item.size == "wide" { "变 1×1" } else { "变 2×1" },
                        sz_r,
                        9.5,
                        TextWeight::SemiBold,
                        white,
                        TextAlign::Center,
                    );
                    hits.push((sz_r, WidgetHit::Action(AppAction::WidgetToggleSize(item.id.clone()))));

                    let up_r = RectF::new(bar.right() - 44.0, bar.y + 1.0, 20.0, 20.0);
                    let dn_r = RectF::new(bar.right() - 22.0, bar.y + 1.0, 20.0, 20.0);
                    c.fill_circle(up_r.cx(), up_r.cy(), 8.5, Color::rgba(1.0, 1.0, 1.0, 0.22));
                    c.fill_circle(dn_r.cx(), dn_r.cy(), 8.5, Color::rgba(1.0, 1.0, 1.0, 0.22));
                    c.draw_text("↑", up_r, 10.5, TextWeight::Bold, white, TextAlign::Center);
                    c.draw_text("↓", dn_r, 10.5, TextWeight::Bold, white, TextAlign::Center);
                    hits.push((up_r, WidgetHit::Action(AppAction::WidgetMove { id: item.id.clone(), delta: -1 })));
                    hits.push((dn_r, WidgetHit::Action(AppAction::WidgetMove { id: item.id.clone(), delta: 1 })));
                }
            }
        });

        self.hits = hits;
        self.dirty = false;
    }
}

pub fn render_widget_card(
    c: &GlassCanvas<'_>,
    item: &WidgetItemConfig,
    card: RectF,
    snap: &AppSnapshot,
    theme: &Theme,
    editing: bool,
    hits: &mut Vec<(RectF, WidgetHit)>,
) {
    let now = Local::now();
    let is_wide = card.w > 220.0;
    c.draw_liquid_glass(card, 22.0, theme, false);

    match item.kind.as_str() {
        "clock" => {
            let hm = now.format("%H:%M").to_string();
            let sec = now.format("%S").to_string();
            let wd = match now.weekday() {
                chrono::Weekday::Mon => "星期一",
                chrono::Weekday::Tue => "星期二",
                chrono::Weekday::Wed => "星期三",
                chrono::Weekday::Thu => "星期四",
                chrono::Weekday::Fri => "星期五",
                chrono::Weekday::Sat => "星期六",
                chrono::Weekday::Sun => "星期日",
            };
            c.draw_text(
                wd,
                RectF::new(card.x + 14.0, card.y + 14.0, card.w - 28.0, 18.0),
                11.5,
                TextWeight::SemiBold,
                theme.accent,
                TextAlign::Left,
            );
            c.draw_text(
                &hm,
                RectF::new(card.x + 12.0, card.y + 36.0, card.w - 24.0, 46.0),
                if is_wide { 42.0 } else { 34.0 },
                TextWeight::Bold,
                theme.text,
                TextAlign::Left,
            );
            c.draw_text(
                &format!("{}  :{sec}", now.format("%m月%d日")),
                RectF::new(card.x + 14.0, card.bottom() - 32.0, card.w - 28.0, 18.0),
                11.5,
                TextWeight::Medium,
                theme.text_muted,
                TextAlign::Left,
            );
        }
        "calendar" => {
            // Classic macOS Calendar red header strip
            let hdr = RectF::new(card.x + 1.0, card.y + 1.0, card.w - 2.0, 30.0);
            c.fill_rounded_rect(hdr, 20.0, theme.danger.with_alpha(0.90));
            c.draw_text(
                &format!("{}月", now.month()),
                hdr,
                12.5,
                TextWeight::Bold,
                Color::rgba(1.0, 1.0, 1.0, 0.98),
                TextAlign::Center,
            );
            c.draw_text(
                &now.day().to_string(),
                RectF::new(card.x + 8.0, card.y + 34.0, card.w - 16.0, 56.0),
                44.0,
                TextWeight::Bold,
                theme.text,
                TextAlign::Center,
            );
            let lunar_txt = solar_to_lunar(now.date_naive())
                .map(|l| format!("{} {}", l.month_name, l.short_label))
                .unwrap_or_default();
            c.draw_text(
                &lunar_txt,
                RectF::new(card.x + 8.0, card.bottom() - 28.0, card.w - 16.0, 18.0),
                11.5,
                TextWeight::SemiBold,
                theme.accent,
                TextAlign::Center,
            );
        }
        "stats" => {
            c.draw_text(
                "系统性能",
                RectF::new(card.x + 14.0, card.y + 10.0, 90.0, 18.0),
                11.5,
                TextWeight::SemiBold,
                theme.text_muted,
                TextAlign::Left,
            );
            c.draw_text(
                &format!("{:.1} MB", snap.stats.process_mem_mb),
                RectF::new(card.right() - 80.0, card.y + 10.0, 66.0, 18.0),
                10.5,
                TextWeight::Bold,
                theme.success,
                TextAlign::Right,
            );
            let cy = card.y + 66.0;
            let track = theme.slider_track;
            if is_wide {
                let xs = [card.x + 56.0, card.cx(), card.right() - 56.0];
                c.draw_arc_ring(xs[0], cy, 24.0, 5.0, snap.stats.cpu_pct as f32 / 100.0, track, theme.accent);
                c.draw_text(&format!("{}%", snap.stats.cpu_pct), RectF::new(xs[0] - 24.0, cy - 10.0, 48.0, 20.0), 12.0, TextWeight::Bold, theme.text, TextAlign::Center);
                c.draw_text("CPU", RectF::new(xs[0] - 24.0, cy + 26.0, 48.0, 16.0), 10.0, TextWeight::Medium, theme.text_muted, TextAlign::Center);

                c.draw_arc_ring(xs[1], cy, 24.0, 5.0, snap.stats.ram_pct as f32 / 100.0, track, theme.purple);
                c.draw_text(&format!("{}%", snap.stats.ram_pct), RectF::new(xs[1] - 24.0, cy - 10.0, 48.0, 20.0), 12.0, TextWeight::Bold, theme.text, TextAlign::Center);
                c.draw_text("内存", RectF::new(xs[1] - 24.0, cy + 26.0, 48.0, 16.0), 10.0, TextWeight::Medium, theme.text_muted, TextAlign::Center);

                let net_p = ((snap.stats.net_rx_bps as f32) / (10.0 * 1024.0 * 1024.0)).clamp(0.05, 1.0);
                c.draw_arc_ring(xs[2], cy, 24.0, 5.0, net_p, track, theme.success);
                c.draw_text(&format_net_speed_short(snap.stats.net_rx_bps), RectF::new(xs[2] - 26.0, cy - 10.0, 52.0, 20.0), 10.5, TextWeight::Bold, theme.text, TextAlign::Center);
                c.draw_text("下行", RectF::new(xs[2] - 24.0, cy + 26.0, 48.0, 16.0), 10.0, TextWeight::Medium, theme.text_muted, TextAlign::Center);
            } else {
                c.draw_arc_ring(card.cx(), cy + 2.0, 30.0, 6.0, snap.stats.cpu_pct as f32 / 100.0, track, theme.accent);
                c.draw_text(&format!("{}%", snap.stats.cpu_pct), RectF::new(card.x, cy - 8.0, card.w, 20.0), 14.0, TextWeight::Bold, theme.text, TextAlign::Center);
                c.draw_text(&format!("RAM {}%", snap.stats.ram_pct), RectF::new(card.x, card.bottom() - 24.0, card.w, 16.0), 10.5, TextWeight::Medium, theme.text_muted, TextAlign::Center);
            }
        }
        "media" => {
            let has_lyric = !snap.media.lyric_cur.is_empty();
            let header = if has_lyric && !snap.media.artist.is_empty() {
                format!("♫ 正在播放 · {}", snap.media.artist)
            } else {
                "♫ 正在播放".to_string()
            };
            c.draw_text(&header, RectF::new(card.x + 14.0, card.y + 12.0, card.w - 28.0, 16.0), 11.0, TextWeight::SemiBold, theme.accent, TextAlign::Left);
            let title = if snap.media.title.is_empty() { "暂无媒体播放" } else { &snap.media.title };
            let artist = if snap.media.artist.is_empty() { "打开音乐应用自动联动" } else { &snap.media.artist };
            c.draw_text(title, RectF::new(card.x + 14.0, card.y + 32.0, card.w - 28.0, 22.0), 13.5, TextWeight::Bold, theme.text, TextAlign::Left);
            let sub = if has_lyric { &snap.media.lyric_cur } else { artist };
            c.draw_text(sub, RectF::new(card.x + 14.0, card.y + 54.0, card.w - 28.0, 18.0), 11.0, TextWeight::Normal, theme.text_muted, TextAlign::Left);

            if !editing {
                let by = card.bottom() - 36.0;
                let cx = card.cx();
                let b_prev = RectF::new(cx - 56.0, by, 32.0, 26.0);
                let b_play = RectF::new(cx - 18.0, by, 36.0, 26.0);
                let b_next = RectF::new(cx + 24.0, by, 32.0, 26.0);
                for (r, lbl, act) in [
                    (b_prev, "⏮", "prev"),
                    (b_play, if snap.media.playing { "⏸" } else { "▶" }, "toggle"),
                    (b_next, "⏭", "next"),
                ] {
                    c.fill_rounded_rect(r, 9.0, theme.input_bg);
                    c.draw_text(lbl, r, 12.0, TextWeight::Bold, theme.text, TextAlign::Center);
                    hits.push((r, WidgetHit::Action(AppAction::MediaControl(act))));
                }
            }
        }
        "ai_quota" => {
            c.draw_text("✦ AI 额度监控", RectF::new(card.x + 14.0, card.y + 12.0, 120.0, 18.0), 11.5, TextWeight::SemiBold, theme.purple, TextAlign::Left);
            c.draw_text(
                &snap.ai_quota.compact_text,
                RectF::new(card.x + 14.0, card.y + 34.0, card.w - 28.0, 24.0),
                15.0,
                TextWeight::Bold,
                if snap.ai_quota.is_low { theme.danger } else { theme.text },
                TextAlign::Left,
            );
            c.draw_text_ex(
                &snap.ai_quota.summary_line,
                RectF::new(card.x + 14.0, card.y + 62.0, card.w - 28.0, 32.0),
                10.5,
                TextWeight::Normal,
                theme.text_muted,
                TextAlign::Left,
                true,
                false,
            );
            let pct = snap.ai_quota.primary_pct.unwrap_or(0) as f32 / 100.0;
            let bar = RectF::new(card.x + 14.0, card.bottom() - 18.0, card.w - 28.0, 5.0);
            c.fill_rounded_rect(bar, 2.5, theme.input_bg);
            c.fill_rounded_rect(
                RectF::new(bar.x, bar.y, bar.w * pct.clamp(0.0, 1.0), bar.h),
                2.5,
                if snap.ai_quota.is_low { theme.danger } else { theme.purple },
            );
        }
        "countdown" => {
            let target_str = if item.subtitle.is_empty() { "2027-01-01" } else { &item.subtitle };
            let title = if item.title.is_empty() { "2027 元旦" } else { &item.title };
            let days = NaiveDate::parse_from_str(target_str, "%Y-%m-%d")
                .map(|d| (d - now.date_naive()).num_days())
                .unwrap_or(30);
            c.draw_text("倒数日", RectF::new(card.x + 14.0, card.y + 12.0, card.w - 28.0, 16.0), 11.0, TextWeight::SemiBold, theme.warn, TextAlign::Left);
            c.draw_text(
                &format!("{} 天", days.abs()),
                RectF::new(card.x + 14.0, card.y + 38.0, card.w - 28.0, 42.0),
                32.0,
                TextWeight::Bold,
                theme.text,
                TextAlign::Left,
            );
            c.draw_text(
                &format!("{title} · {target_str}"),
                RectF::new(card.x + 14.0, card.bottom() - 28.0, card.w - 28.0, 18.0),
                11.0,
                TextWeight::Medium,
                theme.text_muted,
                TextAlign::Left,
            );
        }
        "todo" => {
            let title = if item.title.is_empty() { "今日待办" } else { &item.title };
            c.draw_text(&format!("☑ {title}"), RectF::new(card.x + 14.0, card.y + 10.0, card.w - 28.0, 18.0), 12.0, TextWeight::Bold, theme.success, TextAlign::Left);
            let lines: Vec<&str> = if item.subtitle.is_empty() {
                vec!["检查今日 AI 任务进度", "整理代码与提交", "喝水休息 5 分钟"]
            } else {
                item.subtitle.lines().filter(|s| !s.trim().is_empty()).collect()
            };
            for (idx, line) in lines.iter().take(3).enumerate() {
                let row = RectF::new(card.x + 12.0, card.y + 34.0 + idx as f32 * 26.0, card.w - 24.0, 22.0);
                let done = (item.checked_mask & (1 << idx)) != 0;
                c.fill_circle(
                    row.x + 8.0,
                    row.cy(),
                    6.5,
                    if done { theme.success } else { theme.input_bg },
                );
                c.draw_text(
                    line,
                    RectF::new(row.x + 22.0, row.y, row.w - 24.0, row.h),
                    11.5,
                    TextWeight::Medium,
                    if done { theme.text_tertiary } else { theme.text },
                    TextAlign::Left,
                );
                if !editing {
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
            // Yellow macOS Notes header bar
            let hdr = RectF::new(card.x + 1.0, card.y + 1.0, card.w - 2.0, 28.0);
            c.fill_rounded_rect(hdr, 20.0, Color::rgb_u8(245, 194, 48, 0.92));
            let title = if item.title.is_empty() { "桌面备忘录" } else { &item.title };
            c.draw_text(title, hdr.inset(14.0, 0.0), 12.0, TextWeight::Bold, Color::rgb_u8(36, 28, 8, 1.0), TextAlign::Left);
            let body = if item.subtitle.is_empty() {
                "纯 Rust 原生 180Hz 液态玻璃桌面\n点击顶部「编辑」可自由增删排序小组件"
            } else {
                &item.subtitle
            };
            c.draw_text_ex(
                body,
                RectF::new(card.x + 14.0, card.y + 36.0, card.w - 28.0, card.h - 46.0),
                11.5,
                TextWeight::Normal,
                theme.text,
                TextAlign::Left,
                true,
                false,
            );
        }
        _ => {
            // weather
            let city = if item.title.is_empty() { "北京" } else { &item.title };
            c.fill_gradient_rounded_rect(
                card.inset(1.0, 1.0),
                21.0,
                Color::rgb_u8(46, 134, 222, 0.88),
                Color::rgb_u8(27, 82, 168, 0.92),
            );
            let white = Color::rgba(1.0, 1.0, 1.0, 0.96);
            c.draw_text(city, RectF::new(card.x + 14.0, card.y + 12.0, card.w - 28.0, 18.0), 12.5, TextWeight::SemiBold, white, TextAlign::Left);
            c.draw_text("☀ 晴", RectF::new(card.x + 14.0, card.y + 42.0, card.w - 28.0, 38.0), 26.0, TextWeight::Bold, white, TextAlign::Left);
            c.draw_text("空气良 · 适宜外出", RectF::new(card.x + 14.0, card.bottom() - 28.0, card.w - 28.0, 18.0), 10.5, TextWeight::Normal, white.with_alpha(0.85), TextAlign::Left);
        }
    }
}
