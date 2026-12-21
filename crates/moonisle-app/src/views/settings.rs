use crate::actions::AppAction;
use moonisle_core::config::MacDeskConfig;
use moonisle_gfx::canvas::{GlassCanvas, RectF};
use moonisle_gfx::device::{GpuDevice, TextAlign, TextWeight};
use moonisle_gfx::surface::{ComposedWindow, MouseButton, WindowEvent, WindowSpec};
use moonisle_gfx::theme::{Color, Theme};
use moonisle_gfx::widgets_ui::{draw_mac_switch, draw_pill_button};
use moonisle_win32::app_index::mydockfinder_root_dir;
use moonisle_win32::osd_suppress::query_mydockfinder_mediatype;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    IslandOsd,
    Launchpad,
    Appearance,
}

#[derive(Clone)]
enum PrefHit {
    Close,
    Tab(SettingsTab),
    Action(AppAction),
}

/// Native GPU-rendered macOS-style Preferences window for MoonIsle.
pub struct SettingsView {
    pub win: ComposedWindow,
    pub open: bool,
    opened_at: Option<Instant>,
    active_tab: SettingsTab,
    hits: Vec<(RectF, PrefHit)>,
    hover_pos: Option<(f32, f32)>,
    dragging: bool,
    drag_offset: (f32, f32),
    pub status_hint: Option<(String, Instant)>,
    pub dirty: bool,
}

impl SettingsView {
    const W: i32 = 660;
    const H: i32 = 472;

    pub fn new(screen_w: i32, screen_h: i32) -> anyhow::Result<Self> {
        let win = ComposedWindow::new(
            "月屿偏好设置",
            WindowSpec {
                x: (screen_w - Self::W) / 2,
                y: (screen_h - Self::H) / 2,
                width: Self::W,
                height: Self::H,
                topmost: true,
                no_activate: false,
                accept_drops: false,
                desktop_layer: false,
            },
        )?;
        Ok(Self {
            win,
            open: false,
            opened_at: None,
            active_tab: SettingsTab::IslandOsd,
            hits: Vec::new(),
            hover_pos: None,
            dragging: false,
            drag_offset: (0.0, 0.0),
            status_hint: None,
            dirty: false,
        })
    }

    pub fn open_panel(&mut self) {
        self.open = true;
        self.opened_at = Some(Instant::now());
        self.dirty = true;
    }

    pub fn set_hint(&mut self, msg: impl Into<String>) {
        self.status_hint = Some((msg.into(), Instant::now() + std::time::Duration::from_secs(4)));
        self.dirty = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.opened_at = None;
        self.dragging = false;
        self.win.hide_and_release();
        self.dirty = false;
    }

    pub fn handle_events(&mut self, actions: &mut Vec<AppAction>) {
        if let Some((_, exp)) = &self.status_hint {
            if Instant::now() >= *exp {
                self.status_hint = None;
                self.dirty = true;
            }
        }
        for ev in self.win.drain_events() {
            match ev {
                WindowEvent::CloseRequested | WindowEvent::KeyDown { vk: 0x1B } => self.close(),
                WindowEvent::PointerMove { x, y } => {
                    self.hover_pos = Some((x, y));
                    if self.dragging {
                        let (gx, gy) = moonisle_win32::windows::get_cursor_pos();
                        let nx = gx - (self.drag_offset.0 * self.win.dpi_scale).round() as i32;
                        let ny = gy - (self.drag_offset.1 * self.win.dpi_scale).round() as i32;
                        self.win.set_bounds(nx, ny, Self::W, Self::H);
                    } else {
                        self.dirty = true;
                    }
                }
                WindowEvent::PointerUp {
                    button: MouseButton::Left,
                    ..
                } => self.dragging = false,
                WindowEvent::PointerDown {
                    x,
                    y,
                    button: MouseButton::Left,
                } => {
                    if let Some((_, hit)) = self.hits.iter().find(|(r, _)| r.contains(x, y)).cloned() {
                        match hit {
                            PrefHit::Close => self.close(),
                            PrefHit::Tab(tab) => {
                                self.active_tab = tab;
                                self.dirty = true;
                            }
                            PrefHit::Action(act) => {
                                actions.push(act);
                                self.dirty = true;
                            }
                        }
                    } else if y <= 46.0 {
                        self.dragging = true;
                        self.drag_offset = (x, y);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn render(&mut self, gpu: &GpuDevice, cfg: &MacDeskConfig, theme: &Theme) {
        if !self.open {
            self.win.hide_and_release();
            self.dirty = false;
            return;
        }
        if self
            .opened_at
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(120))
        {
            self.win.bring_to_front();
        } else {
            self.win.show();
        }

        let active_tab = self.active_tab;
        let hover_pos = self.hover_pos;
        let mdf_dir = mydockfinder_root_dir();
        let mdf_media = query_mydockfinder_mediatype();
        let hint_text = self.status_hint.as_ref().map(|(s, _)| s.clone());
        let mut hits = Vec::new();

        let _ = self.win.render(gpu, |c: &mut GlassCanvas<'_>| {
            let root = RectF::new(8.0, 8.0, Self::W as f32 - 16.0, Self::H as f32 - 16.0);
            c.draw_liquid_glass(root, 22.0, theme, true);

            // Left macOS Sidebar
            let sb = RectF::new(root.x, root.y, 178.0, root.h);
            c.fill_rounded_rect(sb, 22.0, theme.surface_card);
            c.draw_line(
                sb.right(),
                root.y + 10.0,
                sb.right(),
                root.bottom() - 10.0,
                theme.glass_divider,
                0.8,
            );

            let close_dot = RectF::new(sb.x + 14.0, sb.y + 15.0, 14.0, 14.0);
            c.fill_circle(close_dot.cx(), close_dot.cy(), 6.0, theme.danger);
            hits.push((close_dot.inset(-4.0, -4.0), PrefHit::Close));
            c.draw_text(
                "月屿设置",
                RectF::new(sb.x + 38.0, sb.y + 11.0, 126.0, 22.0),
                14.0,
                TextWeight::Bold,
                theme.text,
                TextAlign::Left,
            );

            let nav = [
                (SettingsTab::IslandOsd, "灵动岛与提示", Color::rgb_u8(255, 159, 10, 1.0)),
                (SettingsTab::Launchpad, "启动台定制", Color::rgb_u8(10, 132, 255, 1.0)),
                (SettingsTab::Appearance, "外观与桌面", Color::rgb_u8(175, 82, 222, 1.0)),
            ];
            for (i, (tab, title, badge)) in nav.iter().enumerate() {
                let row = RectF::new(sb.x + 10.0, sb.y + 52.0 + i as f32 * 44.0, sb.w - 20.0, 36.0);
                let active = *tab == active_tab;
                let hov = hover_pos.is_some_and(|(hx, hy)| row.contains(hx, hy));
                if active {
                    c.fill_rounded_rect(row, 10.0, theme.accent);
                } else if hov {
                    c.fill_rounded_rect(row, 10.0, theme.glass_hover);
                }
                c.fill_circle(
                    row.x + 16.0,
                    row.cy(),
                    5.5,
                    if active {
                        Color::rgba(1.0, 1.0, 1.0, 0.94)
                    } else {
                        *badge
                    },
                );
                c.draw_text(
                    title,
                    RectF::new(row.x + 30.0, row.y, row.w - 36.0, row.h),
                    12.5,
                    if active {
                        TextWeight::SemiBold
                    } else {
                        TextWeight::Medium
                    },
                    if active {
                        Color::rgba(1.0, 1.0, 1.0, 0.98)
                    } else {
                        theme.text
                    },
                    TextAlign::Left,
                );
                hits.push((row, PrefHit::Tab(*tab)));
            }

            // Main content area
            let main = RectF::new(
                sb.right() + 20.0,
                root.y + 16.0,
                root.w - sb.w - 38.0,
                root.h - 32.0,
            );
            let page_title = match active_tab {
                SettingsTab::IslandOsd => "灵动岛与音量/亮度提示",
                SettingsTab::Launchpad => "启动台排序与外观定制",
                SettingsTab::Appearance => "外观主题与桌面小组件",
            };
            c.draw_text(
                page_title,
                RectF::new(main.x, main.y, main.w - 36.0, 26.0),
                17.0,
                TextWeight::Bold,
                theme.text,
                TextAlign::Left,
            );
            let cls_btn = RectF::new(main.right() - 28.0, main.y, 28.0, 28.0);
            let cls_hov = hover_pos.is_some_and(|(hx, hy)| cls_btn.contains(hx, hy));
            c.fill_rounded_rect(
                cls_btn,
                8.0,
                if cls_hov { theme.danger } else { theme.surface_card },
            );
            c.draw_text(
                "×",
                cls_btn,
                16.0,
                TextWeight::SemiBold,
                if cls_hov {
                    Color::rgba(1.0, 1.0, 1.0, 0.98)
                } else {
                    theme.text
                },
                TextAlign::Center,
            );
            hits.push((cls_btn, PrefHit::Close));

            let draw_switch_row = |c: &mut GlassCanvas<'_>,
                                   hits: &mut Vec<(RectF, PrefHit)>,
                                   y: f32,
                                   title: &str,
                                   desc: &str,
                                   on: bool,
                                   act: AppAction| {
                let card = RectF::new(main.x, y, main.w, 54.0);
                c.fill_rounded_rect(card, 13.0, theme.surface_card);
                c.stroke_rounded_rect(
                    card,
                    13.0,
                    theme.glass_divider.with_alpha(if theme.dark { 0.16 } else { 0.09 }),
                    0.8,
                );
                c.draw_text(
                    title,
                    RectF::new(card.x + 14.0, card.y + 8.0, card.w - 80.0, 19.0),
                    13.0,
                    TextWeight::SemiBold,
                    theme.text,
                    TextAlign::Left,
                );
                c.draw_text(
                    desc,
                    RectF::new(card.x + 14.0, card.y + 28.0, card.w - 80.0, 18.0),
                    11.0,
                    TextWeight::Normal,
                    theme.text_muted,
                    TextAlign::Left,
                );
                let sw = RectF::new(card.right() - 56.0, card.cy() - 12.0, 42.0, 24.0);
                draw_mac_switch(c, sw, on, theme);
                hits.push((sw.inset(-6.0, -6.0), PrefHit::Action(act)));
            };

            let mut y = main.y + 42.0;
            match active_tab {
                SettingsTab::IslandOsd => {
                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "在灵动岛显示音量与亮度提示",
                        "使用 Apple 风格动态声波、旋转太阳与丝滑弹簧条",
                        cfg.osd.enabled,
                        AppAction::ToggleOsdEnabled,
                    );
                    y += 62.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "关闭 Windows 原生音量/亮度弹窗",
                        "自动屏蔽 Win10/Win11 系统自带硬件指示条，避免双弹窗重叠",
                        cfg.osd.replace_native,
                        AppAction::ToggleSuppressNativeOsd,
                    );
                    y += 62.0;

                    // MyDockFinder OSD suppression card with one-click Restart button
                    let mdf_card = RectF::new(main.x, y, main.w, 86.0);
                    c.fill_rounded_rect(mdf_card, 13.0, theme.surface_card);
                    c.stroke_rounded_rect(
                        mdf_card,
                        13.0,
                        theme.glass_divider.with_alpha(if theme.dark { 0.16 } else { 0.09 }),
                        0.8,
                    );
                    c.draw_text(
                        "关闭 MyDockFinder 音量/亮度提示",
                        RectF::new(mdf_card.x + 14.0, mdf_card.y + 9.0, mdf_card.w - 80.0, 19.0),
                        13.0,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );
                    let mdf_desc = match (&mdf_dir, &mdf_media) {
                        (Some(_), Some(mt)) if mt == "0" => {
                            "已将 MyDockFinder 的 mediatype 设为 0（已关闭其自带提示）".to_string()
                        }
                        (Some(_), Some(mt)) => {
                            format!("检测到 MyDockFinder（当前 mediatype={mt}），开启将自动关闭")
                        }
                        (Some(_), None) => "已检测到 MyDockFinder，开启将写入 mediatype=0".to_string(),
                        (None, _) => "未检测到本机 MyDockFinder 目录".to_string(),
                    };
                    c.draw_text(
                        &mdf_desc,
                        RectF::new(mdf_card.x + 14.0, mdf_card.y + 30.0, mdf_card.w - 80.0, 18.0),
                        11.0,
                        TextWeight::Normal,
                        theme.text_muted,
                        TextAlign::Left,
                    );
                    let sw = RectF::new(mdf_card.right() - 56.0, mdf_card.y + 16.0, 42.0, 24.0);
                    draw_mac_switch(c, sw, cfg.osd.suppress_mydockfinder_osd, theme);
                    hits.push((sw.inset(-6.0, -6.0), PrefHit::Action(AppAction::ToggleSuppressMdfOsd)));

                    let restart_btn = RectF::new(mdf_card.x + 14.0, mdf_card.bottom() - 32.0, 174.0, 24.0);
                    draw_pill_button(
                        c,
                        restart_btn,
                        "重启 MyDockFinder 立即生效",
                        false,
                        hover_pos.is_some_and(|(hx, hy)| restart_btn.contains(hx, hy)),
                        theme,
                    );
                    hits.push((restart_btn, PrefHit::Action(AppAction::RestartMyDockFinder)));
                    y += 94.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "显示灵动岛下方阴影",
                        "关闭后灵动岛底部边缘完全干净无投影（默认关闭）",
                        cfg.island.show_shadow,
                        AppAction::ToggleIslandShadow,
                    );
                    y += 62.0;

                    // Placement selector
                    let pos_card = RectF::new(main.x, y, main.w, 56.0);
                    c.fill_rounded_rect(pos_card, 13.0, theme.surface_card);
                    c.draw_text(
                        "灵动岛位置",
                        RectF::new(pos_card.x + 14.0, pos_card.y, 92.0, pos_card.h),
                        13.0,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );
                    let mut px = pos_card.x + 114.0;
                    for (id, lbl) in [("split", "顶部贴边"), ("below", "菜单栏下方"), ("notch", "屏幕顶缘")] {
                        let r = RectF::new(px, pos_card.cy() - 14.0, 96.0, 28.0);
                        let active = cfg.island.placement == id || (id == "split" && cfg.island.placement == "top");
                        draw_pill_button(
                            c,
                            r,
                            lbl,
                            active,
                            hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)),
                            theme,
                        );
                        hits.push((r, PrefHit::Action(AppAction::SetIslandPlacement(id.into()))));
                        px += 104.0;
                    }
                }
                SettingsTab::Launchpad => {
                    // Grid layout selector
                    let g_card = RectF::new(main.x, y, main.w, 64.0);
                    c.fill_rounded_rect(g_card, 13.0, theme.surface_card);
                    c.draw_text(
                        "网格布局",
                        RectF::new(g_card.x + 14.0, g_card.y + 8.0, g_card.w - 28.0, 18.0),
                        12.5,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );
                    let mut gx = g_card.x + 14.0;
                    for (lbl, cols, rows) in [("7×5", 7u8, 5u8), ("6×4", 6, 4), ("5×3", 5, 3), ("8×4", 8, 4)] {
                        let r = RectF::new(gx, g_card.y + 30.0, 96.0, 26.0);
                        let active = cfg.launchpad.columns == cols && cfg.launchpad.rows == rows;
                        draw_pill_button(c, r, lbl, active, hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)), theme);
                        hits.push((r, PrefHit::Action(AppAction::LaunchpadSetGrid { cols, rows })));
                        gx += 104.0;
                    }
                    y += 72.0;

                    // Icon size selector
                    let sz_card = RectF::new(main.x, y, main.w, 56.0);
                    c.fill_rounded_rect(sz_card, 13.0, theme.surface_card);
                    c.draw_text(
                        "图标尺寸",
                        RectF::new(sz_card.x + 14.0, sz_card.y, 90.0, sz_card.h),
                        13.0,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );
                    let mut sx = sz_card.x + 112.0;
                    for (lbl, sz) in [("小 (42px)", 42.0_f32), ("中 (50px)", 50.0), ("大 (58px)", 58.0)] {
                        let r = RectF::new(sx, sz_card.cy() - 14.0, 96.0, 28.0);
                        let active = (cfg.launchpad.icon_size - sz).abs() < 3.0;
                        draw_pill_button(c, r, lbl, active, hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)), theme);
                        hits.push((r, PrefHit::Action(AppAction::LaunchpadSetIconSize(sz))));
                        sx += 104.0;
                    }
                    y += 64.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "隐藏启动台应用名称",
                        "仅展示纯净应用图标网格",
                        cfg.launchpad.hide_app_names,
                        AppAction::LaunchpadToggleHideNames,
                    );
                    y += 62.0;

                    // Order & entries management card
                    let act_card = RectF::new(main.x, y, main.w, 78.0);
                    c.fill_rounded_rect(act_card, 13.0, theme.surface_card);
                    let mode_str = if cfg.launchpad.custom_order.is_empty() {
                        "排序：同步 Dock"
                    } else {
                        "排序：自定义"
                    };
                    c.draw_text(
                        mode_str,
                        RectF::new(act_card.x + 14.0, act_card.y + 12.0, act_card.w - 28.0, 19.0),
                        12.5,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );

                    let b1 = RectF::new(act_card.x + 14.0, act_card.bottom() - 40.0, 128.0, 28.0);
                    let b2 = RectF::new(b1.right() + 8.0, b1.y, 104.0, 28.0);
                    let b3 = RectF::new(b2.right() + 8.0, b1.y, 118.0, 28.0);
                    draw_pill_button(c, b1, "同步 Dock 排序", false, hover_pos.is_some_and(|(hx, hy)| b1.contains(hx, hy)), theme);
                    draw_pill_button(c, b2, "+ 添加应用", false, hover_pos.is_some_and(|(hx, hy)| b2.contains(hx, hy)), theme);
                    let hidden_lbl = format!("恢复隐藏 ({})", cfg.launchpad.hidden.len());
                    draw_pill_button(c, b3, &hidden_lbl, false, hover_pos.is_some_and(|(hx, hy)| b3.contains(hx, hy)), theme);
                    hits.push((b1, PrefHit::Action(AppAction::LaunchpadSyncDockOrder)));
                    hits.push((b2, PrefHit::Action(AppAction::LaunchpadPickAddFiles)));
                    hits.push((b3, PrefHit::Action(AppAction::LaunchpadRestoreHidden)));
                }
                SettingsTab::Appearance => {
                    let t_card = RectF::new(main.x, y, main.w, 56.0);
                    c.fill_rounded_rect(t_card, 13.0, theme.surface_card);
                    c.draw_text(
                        "外观模式",
                        RectF::new(t_card.x + 14.0, t_card.y, 90.0, t_card.h),
                        13.0,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );
                    let mut tx = t_card.x + 112.0;
                    for (id, lbl) in [("auto", "跟随系统"), ("dark", "深色"), ("light", "浅色")] {
                        let r = RectF::new(tx, t_card.cy() - 14.0, 94.0, 28.0);
                        let active = cfg.theme == id || (id == "auto" && cfg.theme != "dark" && cfg.theme != "light");
                        draw_pill_button(c, r, lbl, active, hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)), theme);
                        hits.push((r, PrefHit::Action(AppAction::SetThemeMode(id.into()))));
                        tx += 102.0;
                    }
                    y += 64.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "显示桌面小组件",
                        "在桌面右侧显示透明毛玻璃小组件卡片",
                        cfg.widgets.enabled,
                        AppAction::ToggleWidgetsEnabled,
                    );
                    y += 62.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "勿扰模式",
                        "静音新系统通知角标，保持灵动岛专注简洁",
                        cfg.notifications.dnd,
                        AppAction::ToggleDnd,
                    );
                    y += 62.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "护眼夜览色温",
                        "启用柔和暖色屏幕 Gamma 护眼滤镜",
                        cfg.night_shift.enabled,
                        AppAction::ToggleNightShift,
                    );
                    y += 66.0;

                    let gal_btn = RectF::new(main.x, y, 150.0, 32.0);
                    draw_pill_button(c, gal_btn, "打开小组件库…", true, hover_pos.is_some_and(|(hx, hy)| gal_btn.contains(hx, hy)), theme);
                    hits.push((gal_btn, PrefHit::Action(AppAction::OpenWidgetGallery)));
                }
            }

            // Bottom live status toast inside settings window
            if let Some(ref hint) = hint_text {
                let toast = RectF::new(main.x, main.bottom() - 28.0, main.w, 24.0);
                c.fill_rounded_rect(toast, 8.0, theme.accent.with_alpha(0.16));
                c.draw_text(
                    hint,
                    toast.inset(10.0, 0.0),
                    11.5,
                    TextWeight::Medium,
                    theme.accent,
                    TextAlign::Left,
                );
            }
        });

        self.hits = hits;
        self.dirty = false;
    }
}
