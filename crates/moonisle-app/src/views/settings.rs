use crate::actions::AppAction;
use moonisle_core::config::MacDeskConfig;
use moonisle_gfx::canvas::{GlassCanvas, RectF};
use moonisle_gfx::device::{GpuDevice, TextAlign, TextWeight};
use moonisle_gfx::surface::{ComposedWindow, MouseButton, WindowEvent, WindowSpec};
use moonisle_gfx::theme::{Color, Theme};
use moonisle_gfx::widgets_ui::{draw_mac_switch, draw_pill_button};
use moonisle_win32::app_index::{detect_mydockfinder, MyDockFinderEnv};
use moonisle_win32::osd_suppress::query_mydockfinder_mediatype;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    IslandOsd,
    AgentCli,
    Launchpad,
    DockSync,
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
    mdf_env: MyDockFinderEnv,
    mdf_media: Option<String>,
    hits: Vec<(RectF, PrefHit)>,
    hover_pos: Option<(f32, f32)>,
    dragging: bool,
    drag_offset: (f32, f32),
    pub status_hint: Option<(String, Instant)>,
    pub dirty: bool,
}

impl SettingsView {
    const W: i32 = 688;
    const H: i32 = 592;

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
            mdf_env: detect_mydockfinder(),
            mdf_media: query_mydockfinder_mediatype(),
            hits: Vec::new(),
            hover_pos: None,
            dragging: false,
            drag_offset: (0.0, 0.0),
            status_hint: None,
            dirty: false,
        })
    }

    pub fn refresh_env(&mut self) {
        self.mdf_env = detect_mydockfinder();
        self.mdf_media = query_mydockfinder_mediatype();
        if !self.mdf_env.installed && self.active_tab == SettingsTab::DockSync {
            self.active_tab = SettingsTab::IslandOsd;
        }
        self.dirty = true;
    }

    pub fn open_panel(&mut self) {
        self.refresh_env();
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

        let mdf_env = self.mdf_env.clone();
        let mdf_media = self.mdf_media.clone();
        let active_tab = if !mdf_env.installed && self.active_tab == SettingsTab::DockSync {
            self.active_tab = SettingsTab::IslandOsd;
            SettingsTab::IslandOsd
        } else {
            self.active_tab
        };
        let hover_pos = self.hover_pos;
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

            let mut nav: Vec<(SettingsTab, &str, Color)> = vec![
                (SettingsTab::IslandOsd, "灵动岛与提示", Color::rgb_u8(255, 159, 10, 1.0)),
                (SettingsTab::AgentCli, "Agent CLI", Color::rgb_u8(48, 209, 88, 1.0)),
                (SettingsTab::Launchpad, "启动台定制", Color::rgb_u8(10, 132, 255, 1.0)),
            ];
            if mdf_env.installed {
                nav.push((SettingsTab::DockSync, "Dock 联动", Color::rgb_u8(48, 209, 88, 1.0)));
            }
            nav.push((SettingsTab::Appearance, "外观与桌面", Color::rgb_u8(175, 82, 222, 1.0)));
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
                SettingsTab::IslandOsd => "灵动岛与常驻状态",
                SettingsTab::AgentCli => "Agent CLI / TUI 自动扫描与启动",
                SettingsTab::Launchpad => "启动台排序与外观定制",
                SettingsTab::DockSync => "MyDockFinder 联动设置",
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
                    y += 54.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "关闭 Windows 原生音量/亮度弹窗",
                        "自动屏蔽 Win10/Win11 系统自带硬件指示条，避免双弹窗重叠",
                        cfg.osd.replace_native,
                        AppAction::ToggleSuppressNativeOsd,
                    );
                    y += 54.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "显示灵动岛下方阴影",
                        "关闭后灵动岛底部边缘完全干净无投影（默认关闭）",
                        cfg.island.show_shadow,
                        AppAction::ToggleIslandShadow,
                    );
                    y += 54.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "最小化窗口吸入灵动岛",
                        "窗口最小化时缩小上滑吸入灵动岛，展开后可在「窗口」页一键还原",
                        cfg.island.minimize_to_island,
                        AppAction::ToggleMinimizeToIsland,
                    );
                    y += 54.0;

                    // Placement selector (adapts cleanly when MyDockFinder is not installed)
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
                    let places: &[(&str, &str)] = if mdf_env.installed {
                        &[("split", "顶部贴边"), ("below", "菜单栏下方"), ("notch", "屏幕顶缘")]
                    } else {
                        &[("split", "顶部悬浮"), ("notch", "屏幕顶缘")]
                    };
                    for (id, lbl) in places {
                        let r = RectF::new(px, pos_card.cy() - 14.0, 96.0, 28.0);
                        let active = cfg.island.placement == *id || (*id == "split" && cfg.island.placement == "top");
                        draw_pill_button(
                            c,
                            r,
                            lbl,
                            active,
                            hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)),
                            theme,
                        );
                        hits.push((r, PrefHit::Action(AppAction::SetIslandPlacement((*id).into()))));
                        px += 104.0;
                    }
                    y += 58.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "大小写 / NumLock / 输入法切换上岛",
                        "切换时播放类似插电的动态光晕与状态徽章（被动监听不吞键）",
                        cfg.osd.input_status_enabled,
                        AppAction::ToggleInputStatusOsd,
                    );
                    y += 62.0;

                    let bt_card = RectF::new(main.x, y, main.w, 56.0);
                    c.fill_rounded_rect(bt_card, 13.0, theme.surface_card);
                    c.draw_text(
                        "常驻蓝牙电量",
                        RectF::new(bt_card.x + 14.0, bt_card.y + 8.0, 180.0, 19.0),
                        13.0,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );
                    c.draw_text(
                        "耳机 / 鼠标等外设电量常驻（低电量优先排序）",
                        RectF::new(bt_card.x + 14.0, bt_card.y + 28.0, 260.0, 18.0),
                        10.8,
                        TextWeight::Normal,
                        theme.text_muted,
                        TextAlign::Left,
                    );
                    let max_r = RectF::new(bt_card.right() - 146.0, bt_card.cy() - 13.0, 78.0, 26.0);
                    draw_pill_button(
                        c,
                        max_r,
                        &format!("最多 {} 台", cfg.bluetooth.max_resident.clamp(1, 4)),
                        false,
                        hover_pos.is_some_and(|(hx, hy)| max_r.contains(hx, hy)),
                        theme,
                    );
                    hits.push((max_r, PrefHit::Action(AppAction::CycleBtMaxResident)));
                    let bt_sw = RectF::new(bt_card.right() - 56.0, bt_card.cy() - 12.0, 42.0, 24.0);
                    draw_mac_switch(c, bt_sw, cfg.bluetooth.resident_enabled, theme);
                    hits.push((bt_sw.inset(-6.0, -6.0), PrefHit::Action(AppAction::ToggleBtResident)));
                    y += 64.0;

                    let w_card = RectF::new(main.x, y, main.w, 86.0);
                    c.fill_rounded_rect(w_card, 13.0, theme.surface_card);
                    c.draw_text(
                        "常驻天气",
                        RectF::new(w_card.x + 14.0, w_card.y + 10.0, 120.0, 19.0),
                        13.0,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );
                    let w_ref = RectF::new(w_card.right() - 126.0, w_card.y + 8.0, 58.0, 24.0);
                    draw_pill_button(c, w_ref, "刷新", false, hover_pos.is_some_and(|(hx, hy)| w_ref.contains(hx, hy)), theme);
                    hits.push((w_ref, PrefHit::Action(AppAction::RefreshWeather)));
                    let w_sw = RectF::new(w_card.right() - 56.0, w_card.y + 8.0, 42.0, 24.0);
                    draw_mac_switch(c, w_sw, cfg.weather.resident_enabled, theme);
                    hits.push((w_sw.inset(-6.0, -6.0), PrefHit::Action(AppAction::ToggleWeatherResident)));
                    let mut cx = w_card.x + 14.0;
                    for (city_val, lbl) in [
                        ("", "自动"),
                        ("北京", "北京"),
                        ("上海", "上海"),
                        ("广州", "广州"),
                        ("深圳", "深圳"),
                        ("杭州", "杭州"),
                        ("成都", "成都"),
                    ] {
                        let cr = RectF::new(cx, w_card.y + 44.0, 58.0, 26.0);
                        let active = cfg.weather.city == city_val;
                        draw_pill_button(c, cr, lbl, active, hover_pos.is_some_and(|(hx, hy)| cr.contains(hx, hy)), theme);
                        hits.push((cr, PrefHit::Action(AppAction::SetWeatherCity(city_val.into()))));
                        cx += 64.0;
                    }
                    y += 96.0;
                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "天气/电量溶入主岛（悬停分裂）",
                        "听歌时主岛只显示歌词，鼠标移入后天气与电量从左缘平滑分裂出来",
                        cfg.island.resident_hover_reveal,
                        AppAction::ToggleResidentHoverReveal,
                    );
                }
                SettingsTab::AgentCli => {
                    let bar = RectF::new(main.x, y, main.w, 40.0);
                    let b_scan = RectF::new(bar.x, bar.y + 5.0, 128.0, 30.0);
                    let b_dir = RectF::new(b_scan.right() + 8.0, bar.y + 5.0, 128.0, 30.0);
                    let b_cfg = RectF::new(b_dir.right() + 8.0, bar.y + 5.0, 118.0, 30.0);
                    for (r, lbl, primary, act) in [
                        (b_scan, "一键扫描本机 CLI", true, AppAction::AgentCliScan),
                        (b_dir, "默认工作目录…", false, AppAction::AgentCliPickWorkdir),
                        (b_cfg, "打开配置 JSON", false, AppAction::AgentCliOpenConfig),
                    ] {
                        draw_pill_button(c, r, lbl, primary, hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)), theme);
                        hits.push((r, PrefHit::Action(act)));
                    }
                    y += 48.0;

                    let term_card = RectF::new(main.x, y, main.w, 50.0);
                    c.fill_rounded_rect(term_card, 13.0, theme.surface_card);
                    c.draw_text("启动终端", RectF::new(term_card.x + 14.0, term_card.y, 76.0, term_card.h), 12.5, TextWeight::SemiBold, theme.text, TextAlign::Left);
                    let mut tx = term_card.x + 92.0;
                    for (id, lbl) in [("auto", "自动 (WT)"), ("wt", "Terminal"), ("pwsh", "PowerShell"), ("cmd", "CMD")] {
                        let tr = RectF::new(tx, term_card.cy() - 13.0, 86.0, 26.0);
                        let active = cfg.agent_cli.terminal == id;
                        draw_pill_button(c, tr, lbl, active, hover_pos.is_some_and(|(hx, hy)| tr.contains(hx, hy)), theme);
                        hits.push((tr, PrefHit::Action(AppAction::AgentCliSetTerminal(id.into()))));
                        tx += 92.0;
                    }
                    y += 58.0;

                    let wd_text = if cfg.agent_cli.default_workdir.is_empty() {
                        "当前工作目录：系统用户主目录".to_string()
                    } else {
                        format!("当前工作目录：{}", cfg.agent_cli.default_workdir)
                    };
                    c.draw_text_ex(&wd_text, RectF::new(main.x + 4.0, y, main.w - 8.0, 18.0), 11.0, TextWeight::Normal, theme.text_muted, TextAlign::Left, false, true);
                    y += 24.0;

                    for item in cfg.agent_cli.items.iter().take(5) {
                        let card = RectF::new(main.x, y, main.w, 56.0);
                        c.fill_rounded_rect(card, 13.0, theme.surface_card);
                        let is_def = item.id == cfg.agent_cli.default_id;
                        let status_col = if item.detected {
                            Color::rgb_u8(48, 209, 88, 1.0)
                        } else {
                            theme.text_muted
                        };
                        c.fill_circle(card.x + 16.0, card.y + 19.0, 4.5, status_col);
                        c.draw_text(
                            &item.name,
                            RectF::new(card.x + 28.0, card.y + 8.0, 160.0, 19.0),
                            13.0,
                            TextWeight::SemiBold,
                            theme.text,
                            TextAlign::Left,
                        );
                        let sub = if item.detected {
                            item.command.as_str()
                        } else {
                            "未检测到（安装后点击扫描）"
                        };
                        c.draw_text_ex(
                            sub,
                            RectF::new(card.x + 28.0, card.y + 28.0, card.w - 260.0, 18.0),
                            10.2,
                            TextWeight::Normal,
                            theme.text_muted,
                            TextAlign::Left,
                            false,
                            true,
                        );
                        let sw = RectF::new(card.right() - 54.0, card.cy() - 12.0, 40.0, 24.0);
                        draw_mac_switch(c, sw, item.enabled, theme);
                        hits.push((sw.inset(-4.0, -4.0), PrefHit::Action(AppAction::AgentCliToggleEnabled(item.id.clone()))));
                        let launch_r = RectF::new(sw.x - 62.0, card.cy() - 12.0, 54.0, 24.0);
                        draw_pill_button(c, launch_r, "启动", item.detected, hover_pos.is_some_and(|(hx, hy)| launch_r.contains(hx, hy)), theme);
                        if item.detected {
                            hits.push((launch_r, PrefHit::Action(AppAction::AgentCliLaunch(item.id.clone()))));
                        }
                        let def_r = RectF::new(launch_r.x - 68.0, card.cy() - 12.0, 62.0, 24.0);
                        draw_pill_button(c, def_r, if is_def { "默认" } else { "设默认" }, is_def, hover_pos.is_some_and(|(hx, hy)| def_r.contains(hx, hy)), theme);
                        hits.push((def_r, PrefHit::Action(AppAction::AgentCliSetDefault(item.id.clone()))));
                        y += 62.0;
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

                    // App Source selector (clean & understandable for all users)
                    let src_card = RectF::new(main.x, y, main.w, 66.0);
                    c.fill_rounded_rect(src_card, 13.0, theme.surface_card);
                    c.draw_text(
                        "应用来源",
                        RectF::new(src_card.x + 14.0, src_card.y + 8.0, src_card.w - 28.0, 18.0),
                        12.5,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );
                    let mut src_x = src_card.x + 14.0;
                    for (id, lbl) in [
                        ("desktop", "智能桌面"),
                        ("all", "全部应用"),
                        ("custom", "仅手动添加"),
                    ] {
                        let r = RectF::new(src_x, src_card.y + 30.0, 118.0, 26.0);
                        let active = cfg.launchpad.source_mode == id;
                        draw_pill_button(c, r, lbl, active, hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)), theme);
                        hits.push((r, PrefHit::Action(AppAction::LaunchpadSetSourceMode(id.into()))));
                        src_x += 126.0;
                    }
                    y += 74.0;

                    // Order & entries management card (Dock-free)
                    let act_card = RectF::new(main.x, y, main.w, 78.0);
                    c.fill_rounded_rect(act_card, 13.0, theme.surface_card);
                    let mode_str = if cfg.launchpad.custom_order.is_empty() {
                        "排序：默认"
                    } else {
                        "排序：自定义拖拽"
                    };
                    c.draw_text(
                        mode_str,
                        RectF::new(act_card.x + 14.0, act_card.y + 12.0, act_card.w - 28.0, 19.0),
                        12.5,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );

                    let b1 = RectF::new(act_card.x + 14.0, act_card.bottom() - 40.0, 114.0, 28.0);
                    let b2 = RectF::new(b1.right() + 8.0, b1.y, 108.0, 28.0);
                    let b3 = RectF::new(b2.right() + 8.0, b1.y, 122.0, 28.0);
                    draw_pill_button(c, b1, "+ 添加应用", false, hover_pos.is_some_and(|(hx, hy)| b1.contains(hx, hy)), theme);
                    draw_pill_button(c, b2, "重置排序", false, hover_pos.is_some_and(|(hx, hy)| b2.contains(hx, hy)), theme);
                    let hidden_lbl = format!("恢复隐藏 ({})", cfg.launchpad.hidden.len());
                    draw_pill_button(c, b3, &hidden_lbl, false, hover_pos.is_some_and(|(hx, hy)| b3.contains(hx, hy)), theme);
                    hits.push((b1, PrefHit::Action(AppAction::LaunchpadPickAddFiles)));
                    hits.push((b2, PrefHit::Action(AppAction::LaunchpadResetOrder)));
                    hits.push((b3, PrefHit::Action(AppAction::LaunchpadRestoreHidden)));
                }
                SettingsTab::DockSync => {
                    // Detection info card (only rendered when MyDockFinder is detected)
                    let info_card = RectF::new(main.x, y, main.w, 86.0);
                    c.fill_rounded_rect(info_card, 13.0, theme.surface_card);
                    c.stroke_rounded_rect(
                        info_card,
                        13.0,
                        theme.glass_divider.with_alpha(if theme.dark { 0.16 } else { 0.09 }),
                        0.8,
                    );
                    c.draw_text(
                        "已检测到 MyDockFinder",
                        RectF::new(info_card.x + 14.0, info_card.y + 10.0, 220.0, 20.0),
                        13.5,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );
                    let badge_r = RectF::new(info_card.right() - 78.0, info_card.y + 10.0, 64.0, 20.0);
                    let badge_col = if mdf_env.running { theme.success } else { theme.text_tertiary };
                    c.fill_rounded_rect(badge_r, 10.0, badge_col.with_alpha(0.20));
                    c.draw_text(
                        if mdf_env.running { "运行中" } else { "未运行" },
                        badge_r,
                        10.5,
                        TextWeight::SemiBold,
                        badge_col,
                        TextAlign::Center,
                    );
                    let path_txt = mdf_env
                        .root_dir
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    c.draw_text_ex(
                        &path_txt,
                        RectF::new(info_card.x + 14.0, info_card.y + 32.0, info_card.w - 28.0, 18.0),
                        10.8,
                        TextWeight::Normal,
                        theme.text_muted,
                        TextAlign::Left,
                        false,
                        true,
                    );
                    let restart_btn = RectF::new(info_card.x + 14.0, info_card.bottom() - 32.0, 156.0, 24.0);
                    draw_pill_button(
                        c,
                        restart_btn,
                        "重启 MyDockFinder",
                        false,
                        hover_pos.is_some_and(|(hx, hy)| restart_btn.contains(hx, hy)),
                        theme,
                    );
                    hits.push((restart_btn, PrefHit::Action(AppAction::RestartMyDockFinder)));
                    y += 96.0;

                    let mdf_desc = match &mdf_media {
                        Some(mt) if mt == "0" => {
                            "已将 mediatype 设为 0（已关闭自带提示）".to_string()
                        }
                        Some(mt) => {
                            format!("当前 mediatype={mt}，开启将自动写入 0 并需重启生效")
                        }
                        None => "开启将向 config.ini 写入 mediatype=0".to_string(),
                    };
                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "关闭 MyDockFinder 音量/亮度提示",
                        &mdf_desc,
                        cfg.osd.suppress_mydockfinder_osd,
                        AppAction::ToggleSuppressMdfOsd,
                    );
                    y += 62.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "启动台同步 MyDockFinder 应用与排序",
                        "优先读取 Dock 的 launchpad 目录与 padconfig.xml 顺序",
                        cfg.launchpad.sync_mydockfinder,
                        AppAction::LaunchpadToggleSyncMdf,
                    );
                    y += 66.0;

                    let sync_btn = RectF::new(main.x, y, 168.0, 30.0);
                    draw_pill_button(
                        c,
                        sync_btn,
                        "立即重置为 Dock 排序",
                        false,
                        hover_pos.is_some_and(|(hx, hy)| sync_btn.contains(hx, hy)),
                        theme,
                    );
                    hits.push((sync_btn, PrefHit::Action(AppAction::LaunchpadSyncDockOrder)));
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

                    let g_card = RectF::new(main.x, y, main.w, 56.0);
                    c.fill_rounded_rect(g_card, 13.0, theme.surface_card);
                    c.draw_text(
                        "小组件玻璃",
                        RectF::new(g_card.x + 14.0, g_card.y, 90.0, g_card.h),
                        13.0,
                        TextWeight::SemiBold,
                        theme.text,
                        TextAlign::Left,
                    );
                    let mut gx = g_card.x + 112.0;
                    for (id, lbl) in [("clear", "澄澈 26"), ("tinted", "柔色"), ("frosted", "磨砂")] {
                        let r = RectF::new(gx, g_card.cy() - 14.0, 94.0, 28.0);
                        let active = cfg.widgets.glass_style == id
                            || (id == "clear" && cfg.widgets.glass_style != "tinted" && cfg.widgets.glass_style != "frosted");
                        draw_pill_button(c, r, lbl, active, hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)), theme);
                        hits.push((r, PrefHit::Action(AppAction::WidgetSetGlobalGlassStyle(id.into()))));
                        gx += 102.0;
                    }
                    y += 64.0;

                    draw_switch_row(
                        c,
                        &mut hits,
                        y,
                        "显示桌面小组件",
                        "在桌面自由拖拽摆放 macOS 26 液态玻璃小组件",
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
                    y += 64.0;

                    let gal_btn = RectF::new(main.x, y, 148.0, 32.0);
                    let rst_btn = RectF::new(gal_btn.right() + 10.0, y, 144.0, 32.0);
                    draw_pill_button(c, gal_btn, "打开小组件库…", true, hover_pos.is_some_and(|(hx, hy)| gal_btn.contains(hx, hy)), theme);
                    draw_pill_button(c, rst_btn, "重置小组件布局", false, hover_pos.is_some_and(|(hx, hy)| rst_btn.contains(hx, hy)), theme);
                    hits.push((gal_btn, PrefHit::Action(AppAction::OpenWidgetGallery)));
                    hits.push((rst_btn, PrefHit::Action(AppAction::WidgetResetLayout)));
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
