use crate::actions::AppAction;
use moonisle_core::config::MacDeskConfig;
use moonisle_core::dock_metrics::Spring;
use moonisle_core::island_model::{
    compute_left_wing_geom, get_visible_tabs, is_island_visible, resolve_activities,
    resolve_compact_slot, select_resident_bt_devices, ActivityKind, IslandTab,
};
use moonisle_core::state::{
    AppSnapshot, BluetoothDeviceInfo, BtDeviceKind, InputOsdKind, IslandRuntimeState, MediaState,
};
use moonisle_gfx::canvas::{GlassCanvas, LiquidGlassStyle, PhosphorWeight, RectF};
use moonisle_gfx::device::{GpuDevice, TextAlign, TextWeight};
use moonisle_gfx::surface::{ComposedWindow, MouseButton, WindowEvent, WindowSpec};
use moonisle_gfx::theme::{Color, Theme};
use moonisle_gfx::widgets_ui::draw_pill_button;
use moonisle_win32::finder_watch::{finder_bar_snapshot, take_finder_bar_changed};
use moonisle_core::launchpad::{eval_calc, filter_apps, order_apps_with_preferences, AppEntry};
use moonisle_win32::app_index;
use moonisle_win32::icons::IconCache;
use moonisle_win32::lan_share::LanDevice;
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

enum LpWorkerCmd {
    Scan {
        icon_px: i32,
        source_mode: String,
        sync_mydockfinder: bool,
    },
    ScanCatalog { icon_px: i32 },
    ExtractIcons(Vec<(String, i32)>),
}

enum LpWorkerMsg {
    ScanDone {
        apps: Vec<AppEntry>,
        dock_order: Vec<String>,
        files: Vec<AppEntry>,
        has_mdf: bool,
    },
    CatalogDone(Vec<AppEntry>),
    IconsReady,
}

struct Hit {
    rect: RectF,
    action: AppAction,
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1_048_576 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    }
}

fn tab_short_label(id: &str) -> &'static str {
    match id {
        "media" => "媒体",
        "focus" => "专注",
        "weather" => "天气",
        "bt" => "设备",
        "agent" => "CLI",
        "windows" => "窗口",
        "shelf" => "暂存",
        "notif" => "通知",
        "ai" => "AI",
        _ => "快捷",
    }
}

fn bt_kind_icon(kind: BtDeviceKind) -> &'static str {
    match kind {
        BtDeviceKind::Headphones => "headphones",
        BtDeviceKind::Earbuds => "earbuds",
        BtDeviceKind::Mouse => "mouse",
        BtDeviceKind::Keyboard => "keyboard",
        BtDeviceKind::Gamepad => "gamepad",
        BtDeviceKind::Speaker => "speaker",
        _ => "bluetooth",
    }
}

fn bt_battery_color(pct: u8) -> Color {
    if pct <= 15 {
        Color::rgb_u8(255, 69, 58, 1.0)
    } else if pct <= 30 {
        Color::rgb_u8(255, 159, 10, 1.0)
    } else {
        Color::rgb_u8(48, 209, 88, 1.0)
    }
}

struct ResidentLayout {
    bt: Vec<BluetoothDeviceInfo>,
    show_weather: bool,
    w_weather: f32,
    w_bt: f32,
    sep: f32,
    content_w: f32,
}

impl ResidentLayout {
    fn resolve(cfg: &MacDeskConfig, snap: &AppSnapshot) -> Self {
        let bt = select_resident_bt_devices(&snap.bluetooth_devices, &cfg.bluetooth);
        let show_weather =
            cfg.weather.enabled && cfg.weather.resident_enabled && snap.weather.loaded;
        let w_weather = if show_weather { 54.0 } else { 0.0 };
        let w_bt: f32 = bt
            .iter()
            .map(|d| if d.battery.is_some() { 52.0 } else { 24.0 })
            .sum();
        let sep = if show_weather && !bt.is_empty() { 11.0 } else { 0.0 };
        let content_w = w_weather + sep + w_bt;
        Self {
            bt,
            show_weather,
            w_weather,
            w_bt,
            sep,
            content_w,
        }
    }
}

fn parse_hex_color(hex: &str, fallback: Color) -> Color {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        ) {
            return Color::rgb_u8(r, g, b, 1.0);
        }
    }
    fallback
}

#[derive(Clone)]
pub struct MinimizedWindowEntry {
    pub hwnd: isize,
    pub title: String,
    pub app_name: String,
    pub icon_key: String,
}

#[derive(Clone)]
pub struct LanIncomingOffer {
    pub id: u64,
    pub sender: String,
    pub file_name: String,
    pub file_size: u64,
}

#[derive(Clone)]
pub struct IslandOsdBanner {
    pub label: String,
    pub pct: u8,
    pub muted: bool,
    pub active: bool,
    pub badge: String,
    pub kind: BannerKind,
    pub icon_key: String,
    pub bt_kind: BtDeviceKind,
    pub device_id: String,
    pub has_pct: bool,
    pub triggered_at: Instant,
    pub expires_at: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BannerKind {
    Volume,
    Brightness,
    Charging,
    LowBattery,
    TimerDone,
    CapsLock,
    NumLock,
    ImeSwitch,
    BtLow,
    BtConnected,
    WindowMinimized,
}

#[derive(Clone)]
enum LaunchpadUiHit {
    ToggleCustomize,
    TogglePicker,
    PagePrev,
    PageNext,
    PageSelect(usize),
    Action(AppAction),
    RemoveApp(String),
}

/// True 180Hz Spring-Morphing Dynamic Island (Split / Below / Notch) with:
/// Media Player, Pomodoro Focus Timer, Notifications + Mic/Cam Privacy, File Shelf (drag-in & OLE drag-out),
/// 3x3 Quick Actions Grid, Launchpad with MyDockFinder sync + customization, and Apple-grade OSD takeover!
pub struct DynamicIslandView {
    pub win: ComposedWindow,
    screen_w: i32,
    screen_h: i32,
    w_spring: Spring,
    h_spring: Spring,
    hover_expand_spring: Spring,
    osd_pct_spring: Spring,
    osd_stretch_spring: Spring,
    osd_pulse_spring: Spring,
    content_spring: Spring,
    tab_pill_x: Spring,
    tab_pill_w: Spring,
    tab_pill_init: bool,
    tab_label_spring: Spring,
    tab_trans_spring: Spring,
    prev_tab: Option<String>,
    tab_slide_dir: f32,
    pub expanded: bool,
    pub active_tab: String,
    pub osd_banner: Option<IslandOsdBanner>,
    battery_sampled: bool,
    previous_charging: bool,
    low_battery_20_announced: bool,
    low_battery_10_announced: bool,
    pub timer_running: bool,
    pub timer_active: bool,
    pub timer_remaining_sec: u32,
    pub timer_total_sec: u32,
    pub shelf_files: Vec<String>,
    pub notif_selected: Option<i64>,
    notif_scroll_row: usize,
    notif_max_row: usize,
    pub last_timer_tick: Instant,
    wave_phase: f32,
    last_wave_tick: Instant,
    last_topmost_tick: Instant,
    finder_was_visible: bool,
    media_clock_key: String,
    media_anchor_pos: f64,
    media_anchor_at: Instant,
    media_render_pos: f64,
    pill_rect: RectF,
    bubble_rect: RectF,
    resident_rect: RectF,
    resident_wing_rect: RectF,
    resident_weather_rect: RectF,
    resident_bt_rect: RectF,
    resident_split_spring: Spring,
    resident_bloom_spring: Spring,
    resident_split_target: bool,
    resident_hover_inside: bool,
    resident_hover_state_at: Instant,
    global_cursor_local: Option<(f32, f32)>,
    bubble_spring: Spring,
    secondary_activity: Option<moonisle_core::island_model::CompactSlot>,
    manual_override: Option<ActivityKind>,
    activity_signature: Vec<ActivityKind>,
    pub launchpad_open: bool,
    pub launchpad_customizing: bool,
    pub launchpad_picker_open: bool,
    launchpad_picker_scroll: usize,
    launchpad_catalog: Vec<AppEntry>,
    lp_has_mdf: bool,
    lp_source_mode: String,
    lp_sync_mdf: bool,
    launchpad_query: String,
    launchpad_selected: usize,
    launchpad_apps: Vec<AppEntry>,
    launchpad_dock_order: Vec<String>,
    launchpad_files: Vec<AppEntry>,
    launchpad_prev_expanded: bool,
    launchpad_prev_tab: String,
    launchpad_opened_at: Instant,
    launchpad_last_scan: Option<Instant>,
    launchpad_page: usize,
    launchpad_total_pages: usize,
    launchpad_page_spring: Spring,
    launchpad_wheel_accum: i32,
    launchpad_last_page_turn: Instant,
    launchpad_swipe: Option<(f32, f32)>,
    launchpad_grid_w: f32,
    launchpad_hits: Vec<(RectF, String)>,
    launchpad_ui_hits: Vec<(RectF, LaunchpadUiHit)>,
    launchpad_search_rect: RectF,
    launchpad_search_clear_rect: RectF,
    launchpad_drag: Option<(String, String, (f32, f32), (f32, f32), bool)>,
    launchpad_icon_cache: Arc<IconCache>,
    lp_cmd_tx: Sender<LpWorkerCmd>,
    lp_msg_rx: Receiver<LpWorkerMsg>,
    lp_icon_inflight: HashSet<String>,
    lp_scan_inflight: bool,
    satellite_rect: RectF,
    pub lan_peers: Vec<LanDevice>,
    pub lan_phone_url: Option<String>,
    pub lan_offer: Option<LanIncomingOffer>,
    pub lan_progress: Option<(u64, u64, u64)>,
    pub lan_completed: Option<(Option<PathBuf>, Instant)>,
    pub lan_failed_until: Option<Instant>,
    pub lan_send_path: Option<String>,
    pub minimized_windows: Vec<MinimizedWindowEntry>,
    minimize_swallow_spring: Spring,
    minimize_prune_at: Instant,
    hits: Vec<Hit>,
    tab_hits: Vec<(RectF, String)>,
    hover_pos: Option<(f32, f32)>,
    pub dirty: bool,
}

impl DynamicIslandView {
    const WIN_W: i32 = 980;
    const WIN_H_COMPACT: i32 = 64;
    const WIN_H_EXPANDED: i32 = 240;
    const WIN_H_EXPANDED_TALL: i32 = 330;

    fn launchpad_panel_dims(&self) -> (f32, f32) {
        let scale = self.win.dpi_scale.max(0.5);
        let lw = self.screen_w as f32 / scale;
        let lh = self.screen_h as f32 / scale;
        let w = (lw * 0.72).clamp(700.0, 960.0);
        let h = (lh * 0.72).clamp(450.0, 610.0);
        (w, h)
    }

    pub fn new(screen_w: i32, screen_h: i32, cfg: &MacDeskConfig) -> anyhow::Result<Self> {
        let mut win = ComposedWindow::new(
            "MacDesk Dynamic Island",
            WindowSpec {
                x: (screen_w - Self::WIN_W) / 2,
                y: 2,
                width: Self::WIN_W,
                height: Self::WIN_H_COMPACT,
                topmost: true,
                no_activate: true,
                accept_drops: true,
                desktop_layer: false,
            },
        )?;
        // Start click-through outside the compact pill so top of apps is NEVER blocked!
        win.set_click_through(true);
        let lp_icon_cache = Arc::new(IconCache::new(512));
        let (lp_cmd_tx, lp_cmd_rx) = unbounded::<LpWorkerCmd>();
        let (lp_msg_tx, lp_msg_rx) = unbounded::<LpWorkerMsg>();
        let default_icon_px = (50.0 * win.dpi_scale.max(0.5)).round().clamp(48.0, 96.0) as i32;
        let init_source_mode = cfg.launchpad.source_mode.clone();
        let init_sync_mdf = cfg.launchpad.sync_mydockfinder;
        {
            let cache_bg = Arc::clone(&lp_icon_cache);
            let init_mode_bg = init_source_mode.clone();
            let _ = std::thread::Builder::new()
                .name("moonisle-lp-worker".into())
                .spawn(move || {
                    let run_scan = |icon_px: i32, source_mode: &str, sync_mdf: bool| {
                        let env = app_index::detect_mydockfinder();
                        let has_mdf = env.installed;
                        let effective_sync = sync_mdf && env.has_launchpad_dir;
                        let apps = app_index::scan_apps_with_options(source_mode, effective_sync);
                        let dock_order = if effective_sync {
                            app_index::read_mydockfinder_pad_order()
                        } else {
                            Vec::new()
                        };
                        let files = app_index::recent_files();
                        let prewarm: Vec<String> = apps.iter().take(70).map(|a| a.path.clone()).collect();
                        let _ = lp_msg_tx.send(LpWorkerMsg::ScanDone {
                            apps,
                            dock_order,
                            files,
                            has_mdf,
                        });
                        for chunk in prewarm.chunks(10) {
                            let mut any = false;
                            for p in chunk {
                                if cache_bg.get_cached(p, icon_px).is_none() {
                                    let _ = cache_bg.get_or_extract(p, icon_px);
                                    any = true;
                                }
                            }
                            if any {
                                let _ = lp_msg_tx.send(LpWorkerMsg::IconsReady);
                            }
                        }
                    };
                    // Silent background warm-up shortly after launch so first Launchpad open is instant.
                    std::thread::sleep(Duration::from_millis(250));
                    run_scan(default_icon_px, &init_mode_bg, init_sync_mdf);
                    while let Ok(cmd) = lp_cmd_rx.recv() {
                        match cmd {
                            LpWorkerCmd::Scan {
                                icon_px,
                                source_mode,
                                sync_mydockfinder,
                            } => run_scan(icon_px, &source_mode, sync_mydockfinder),
                            LpWorkerCmd::ScanCatalog { icon_px } => {
                                let catalog = app_index::scan_installed_catalog();
                                let prewarm: Vec<String> = catalog.iter().take(24).map(|a| a.path.clone()).collect();
                                let _ = lp_msg_tx.send(LpWorkerMsg::CatalogDone(catalog));
                                let mut any = false;
                                for p in prewarm {
                                    if cache_bg.get_cached(&p, icon_px).is_none() {
                                        let _ = cache_bg.get_or_extract(&p, icon_px);
                                        any = true;
                                    }
                                }
                                if any {
                                    let _ = lp_msg_tx.send(LpWorkerMsg::IconsReady);
                                }
                            }
                            LpWorkerCmd::ExtractIcons(batch) => {
                                let mut extracted_since_notify = 0usize;
                                for (path, size) in batch {
                                    if cache_bg.get_cached(&path, size).is_none() {
                                        let _ = cache_bg.get_or_extract(&path, size);
                                        extracted_since_notify += 1;
                                        if extracted_since_notify >= 6 {
                                            let _ = lp_msg_tx.send(LpWorkerMsg::IconsReady);
                                            extracted_since_notify = 0;
                                        }
                                    }
                                }
                                let _ = lp_msg_tx.send(LpWorkerMsg::IconsReady);
                            }
                        }
                    }
                });
        }
        Ok(Self {
            win,
            screen_w,
            screen_h,
            w_spring: Spring::new(77.0, 235.0, 20.0),
            h_spring: Spring::new(30.0, 235.0, 20.0),
            hover_expand_spring: Spring::new(0.0, 240.0, 22.0),
            osd_pct_spring: Spring::new(50.0, 290.0, 28.0),
            osd_stretch_spring: Spring::new(0.0, 320.0, 18.0),
            osd_pulse_spring: Spring::new(0.0, 280.0, 17.0),
            content_spring: Spring::new(0.0, 290.0, 26.0),
            tab_pill_x: Spring::new(0.0, 340.0, 22.0),
            tab_pill_w: Spring::new(28.0, 340.0, 22.0),
            tab_pill_init: false,
            tab_label_spring: Spring::new(1.0, 260.0, 24.0),
            tab_trans_spring: Spring::new(1.0, 320.0, 30.0),
            prev_tab: None,
            tab_slide_dir: 1.0,
            expanded: false,
            active_tab: "media".into(),
            osd_banner: None,
            battery_sampled: false,
            previous_charging: false,
            low_battery_20_announced: false,
            low_battery_10_announced: false,
            timer_running: false,
            timer_active: false,
            timer_remaining_sec: 25 * 60,
            timer_total_sec: 25 * 60,
            shelf_files: Vec::new(),
            notif_selected: None,
            notif_scroll_row: 0,
            notif_max_row: 0,
            last_timer_tick: Instant::now(),
            wave_phase: 0.0,
            last_wave_tick: Instant::now(),
            last_topmost_tick: Instant::now(),
            finder_was_visible: false,
            media_clock_key: String::new(),
            media_anchor_pos: 0.0,
            media_anchor_at: Instant::now(),
            media_render_pos: 0.0,
            pill_rect: RectF::new(191.5, 2.0, 77.0, 30.0),
            bubble_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            resident_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            resident_wing_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            resident_weather_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            resident_bt_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            resident_split_spring: Spring::new(0.0, 250.0, 20.5),
            resident_bloom_spring: Spring::new(0.0, 230.0, 21.0),
            resident_split_target: false,
            resident_hover_inside: false,
            resident_hover_state_at: Instant::now(),
            global_cursor_local: None,
            bubble_spring: Spring::new(0.0, 210.0, 18.0),
            secondary_activity: None,
            manual_override: None,
            activity_signature: Vec::new(),
            launchpad_open: false,
            launchpad_customizing: false,
            launchpad_picker_open: false,
            launchpad_picker_scroll: 0,
            launchpad_catalog: Vec::new(),
            lp_has_mdf: false,
            lp_source_mode: init_source_mode,
            lp_sync_mdf: init_sync_mdf,
            launchpad_query: String::new(),
            launchpad_selected: 0,
            launchpad_apps: Vec::new(),
            launchpad_dock_order: Vec::new(),
            launchpad_files: Vec::new(),
            launchpad_prev_expanded: false,
            launchpad_prev_tab: "media".into(),
            launchpad_opened_at: Instant::now(),
            launchpad_last_scan: None,
            launchpad_page: 0,
            launchpad_total_pages: 1,
            launchpad_page_spring: Spring::new(0.0, 260.0, 30.0),
            launchpad_wheel_accum: 0,
            launchpad_last_page_turn: Instant::now() - Duration::from_secs(1),
            launchpad_swipe: None,
            launchpad_grid_w: 720.0,
            launchpad_hits: Vec::new(),
            launchpad_ui_hits: Vec::new(),
            launchpad_search_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            launchpad_search_clear_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            launchpad_drag: None,
            launchpad_icon_cache: lp_icon_cache,
            lp_cmd_tx,
            lp_msg_rx,
            lp_icon_inflight: HashSet::new(),
            lp_scan_inflight: true,
            satellite_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            lan_peers: Vec::new(),
            lan_phone_url: None,
            lan_offer: None,
            lan_progress: None,
            lan_completed: None,
            lan_failed_until: None,
            lan_send_path: None,
            minimized_windows: Vec::new(),
            minimize_swallow_spring: Spring::new(0.0, 280.0, 26.0),
            minimize_prune_at: Instant::now(),
            hits: Vec::new(),
            tab_hits: Vec::new(),
            hover_pos: None,
            dirty: true,
        })
    }

    pub fn sync_media_clock(&mut self, media: &MediaState) {
        let key = format!("{}|{}|{}", media.title, media.artist, media.app_name);
        let now = Instant::now();
        let song_changed = key != self.media_clock_key;
        self.media_clock_key = key;
        self.media_anchor_pos = media.pos_sec.max(0.0);
        self.media_anchor_at = now;
        if song_changed || !media.playing || (self.media_anchor_pos - self.media_render_pos).abs() > 0.35 {
            self.media_render_pos = self.media_anchor_pos;
        }
    }

    pub fn push_minimized_window(&mut self, entry: MinimizedWindowEntry) {
        self.minimized_windows.retain(|w| w.hwnd != entry.hwnd);
        self.minimized_windows.insert(0, entry);
        if self.minimized_windows.len() > 12 {
            self.minimized_windows.truncate(12);
        }
        self.dirty = true;
    }

    pub fn remove_minimized_window(&mut self, hwnd: isize) {
        let before = self.minimized_windows.len();
        self.minimized_windows.retain(|w| w.hwnd != hwnd);
        if self.minimized_windows.len() != before {
            self.dirty = true;
        }
    }

    pub fn trigger_minimize_hud(&mut self, app_name: &str, icon_key: &str) {
        self.minimize_swallow_spring.velocity = 14.5;
        if !self.launchpad_open {
            self.osd_stretch_spring.velocity = 38.0;
            self.osd_pulse_spring.velocity = 11.0;
            let trimmed = app_name.trim();
            let short: String = if trimmed.is_empty() {
                "窗口".into()
            } else {
                trimmed.chars().take(12).collect()
            };
            let now = Instant::now();
            self.osd_banner = Some(IslandOsdBanner {
                label: short,
                pct: 100,
                muted: false,
                active: true,
                badge: "已收起".into(),
                kind: BannerKind::WindowMinimized,
                icon_key: icon_key.to_string(),
                bt_kind: BtDeviceKind::Other,
                device_id: String::new(),
                has_pct: false,
                triggered_at: now,
                expires_at: now + std::time::Duration::from_millis(1800),
            });
        }
        self.dirty = true;
    }

    pub fn pill_screen_center_logical(&self) -> (f32, f32) {
        let scale = self.win.dpi_scale.max(0.5);
        let win_lx = self.win.x as f32 / scale;
        let win_ly = self.win.y as f32 / scale;
        (win_lx + self.pill_rect.cx(), win_ly + self.pill_rect.cy())
    }

    pub fn trigger_osd(&mut self, label: &str, pct: u8, muted: bool) {
        let kind = if label == "亮度" {
            BannerKind::Brightness
        } else {
            BannerKind::Volume
        };
        let same_kind = self.osd_banner.as_ref().is_some_and(|b| b.kind == kind);
        if !same_kind {
            self.osd_pct_spring.snap(pct as f32);
            self.osd_stretch_spring.velocity = 42.0;
        } else {
            // Subtle Apple rubber-band impulse on every adjustment, stronger at 0% / 100% bounds
            let bound_boost = if pct == 0 || pct == 100 { 48.0 } else { 22.0 };
            self.osd_stretch_spring.velocity = self.osd_stretch_spring.velocity.clamp(-10.0, 15.0) + bound_boost;
        }
        self.osd_pct_spring.set_target(pct as f32);
        self.osd_pulse_spring.velocity = 11.0;
        self.osd_banner = Some(IslandOsdBanner {
            label: label.to_string(),
            pct,
            muted,
            active: !muted,
            badge: String::new(),
            kind,
            icon_key: String::new(),
            bt_kind: BtDeviceKind::Other,
            device_id: String::new(),
            has_pct: true,
            triggered_at: Instant::now(),
            expires_at: Instant::now() + std::time::Duration::from_millis(1850),
        });
        self.dirty = true;
    }

    pub fn trigger_input_osd(&mut self, kind: InputOsdKind, active: bool, label: &str, badge: &str) {
        let banner_kind = match kind {
            InputOsdKind::CapsLock => BannerKind::CapsLock,
            InputOsdKind::NumLock => BannerKind::NumLock,
            InputOsdKind::ImeSwitch => BannerKind::ImeSwitch,
        };
        self.osd_stretch_spring.velocity = 44.0;
        self.osd_pulse_spring.velocity = 12.0;
        self.osd_pct_spring.snap(0.0);
        self.osd_pct_spring.set_target(100.0);
        let now = Instant::now();
        self.osd_banner = Some(IslandOsdBanner {
            label: label.to_string(),
            pct: if active { 100 } else { 0 },
            muted: !active,
            active,
            badge: badge.to_string(),
            kind: banner_kind,
            icon_key: String::new(),
            bt_kind: BtDeviceKind::Other,
            device_id: String::new(),
            has_pct: false,
            triggered_at: now,
            expires_at: now + std::time::Duration::from_millis(1700),
        });
        self.dirty = true;
    }

    pub fn trigger_bt_low_osd(&mut self, name: &str, pct: u8) {
        let now = Instant::now();
        self.osd_stretch_spring.velocity = 36.0;
        self.osd_pulse_spring.velocity = 10.0;
        let short: String = name.chars().take(12).collect();
        self.osd_banner = Some(IslandOsdBanner {
            label: format!("{short} 电量低"),
            pct,
            muted: false,
            active: false,
            badge: format!("{pct}%"),
            kind: BannerKind::BtLow,
            icon_key: String::new(),
            bt_kind: BtDeviceKind::Other,
            device_id: String::new(),
            has_pct: true,
            triggered_at: now,
            expires_at: now + std::time::Duration::from_millis(2800),
        });
        self.dirty = true;
    }

    pub fn trigger_bt_connected_osd(&mut self, dev: &BluetoothDeviceInfo) {
        if self.launchpad_open {
            return;
        }
        let now = Instant::now();
        self.osd_stretch_spring.velocity = 40.0;
        self.osd_pulse_spring.velocity = 11.0;
        let trimmed = dev.name.trim();
        let short: String = if trimmed.is_empty() {
            "蓝牙设备".into()
        } else {
            trimmed.chars().take(12).collect()
        };
        let (pct, has_pct, badge) = match dev.battery {
            Some(p) => (p, true, format!("{p}%")),
            None => (100, false, "已连接".into()),
        };
        self.osd_banner = Some(IslandOsdBanner {
            label: short,
            pct,
            muted: false,
            active: true,
            badge,
            kind: BannerKind::BtConnected,
            icon_key: String::new(),
            bt_kind: dev.kind,
            device_id: dev.id.clone(),
            has_pct,
            triggered_at: now,
            expires_at: now + std::time::Duration::from_millis(2600),
        });
        self.dirty = true;
    }

    pub fn refresh_bt_connected_osd(&mut self, devices: &[BluetoothDeviceInfo]) {
        if let Some(ref mut osd) = self.osd_banner {
            if osd.kind == BannerKind::BtConnected && !osd.device_id.is_empty() {
                if let Some(dev) = devices.iter().find(|d| d.connected && d.id == osd.device_id) {
                    if let Some(pct) = dev.battery {
                        if !osd.has_pct || osd.pct != pct {
                            osd.pct = pct;
                            osd.has_pct = true;
                            osd.badge = format!("{pct}%");
                            self.dirty = true;
                        }
                    }
                }
            }
        }
    }

    pub fn close_launchpad(&mut self) {
        if !self.launchpad_open {
            return;
        }
        self.launchpad_open = false;
        self.launchpad_customizing = false;
        self.launchpad_picker_open = false;
        self.launchpad_picker_scroll = 0;
        self.launchpad_drag = None;
        self.launchpad_swipe = None;
        self.launchpad_wheel_accum = 0;
        self.expanded = self.launchpad_prev_expanded;
        self.active_tab = self.launchpad_prev_tab.clone();
        self.win.restore_no_activate();
        self.dirty = true;
    }

    pub fn reload_launchpad_apps_with_cfg(&mut self, cfg: &MacDeskConfig) {
        self.lp_source_mode = cfg.launchpad.source_mode.clone();
        self.lp_sync_mdf = cfg.launchpad.sync_mydockfinder;
        self.reload_launchpad_apps();
    }

    pub fn reload_launchpad_apps(&mut self) {
        if !self.lp_scan_inflight {
            let icon_px = (50.0 * self.win.dpi_scale.max(0.5)).round().clamp(48.0, 96.0) as i32;
            self.lp_scan_inflight = true;
            let _ = self.lp_cmd_tx.send(LpWorkerCmd::Scan {
                icon_px,
                source_mode: self.lp_source_mode.clone(),
                sync_mydockfinder: self.lp_sync_mdf,
            });
        }
        self.launchpad_selected = 0;
        self.dirty = true;
    }

    pub fn toggle_launchpad(&mut self) {
        if self.launchpad_open {
            self.close_launchpad();
            return;
        }
        self.launchpad_prev_expanded = self.expanded;
        self.launchpad_prev_tab = self.active_tab.clone();
        let need_scan = self.launchpad_apps.is_empty()
            || self
                .launchpad_last_scan
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
        if need_scan && !self.lp_scan_inflight {
            let icon_px = (50.0 * self.win.dpi_scale.max(0.5)).round().clamp(48.0, 96.0) as i32;
            self.lp_scan_inflight = true;
            let _ = self.lp_cmd_tx.send(LpWorkerCmd::Scan {
                icon_px,
                source_mode: self.lp_source_mode.clone(),
                sync_mydockfinder: self.lp_sync_mdf,
            });
        }
        self.launchpad_query.clear();
        self.launchpad_selected = 0;
        self.launchpad_page = 0;
        self.launchpad_page_spring.snap(0.0);
        self.launchpad_wheel_accum = 0;
        self.launchpad_swipe = None;
        self.launchpad_customizing = false;
        self.launchpad_picker_open = false;
        self.launchpad_picker_scroll = 0;
        self.launchpad_drag = None;
        self.launchpad_opened_at = Instant::now();
        self.launchpad_open = true;
        self.expanded = false;
        self.win.activate_for_input();
        self.dirty = true;
    }

    pub fn current_launchpad_ordered_paths(&self, cfg: &MacDeskConfig) -> Vec<String> {
        let dock_order: &[String] = if cfg.launchpad.sync_mydockfinder {
            &self.launchpad_dock_order
        } else {
            &[]
        };
        order_apps_with_preferences(
            &self.launchpad_apps,
            &cfg.launchpad.pinned,
            &cfg.launchpad.custom_order,
            dock_order,
            &cfg.launchpad.hidden,
            self.launchpad_customizing,
        )
        .into_iter()
        .map(|a| a.path.clone())
        .collect()
    }

    pub fn update_global_cursor(&mut self, gx: f32, gy: f32) {
        let scale = self.win.dpi_scale.max(0.5);
        let win_lx = self.win.x as f32 / scale;
        let win_ly = self.win.y as f32 / scale;
        let lx = gx - win_lx;
        let ly = gy - win_ly;
        self.global_cursor_local = Some((lx, ly));
        let wing_corridor = self.resident_wing_rect.w > 1.0
            && RectF::new(
                self.resident_wing_rect.x - 4.0,
                self.resident_wing_rect.y.min(self.pill_rect.y) - 4.0,
                (self.pill_rect.right() - self.resident_wing_rect.x) + 8.0,
                self.resident_wing_rect.h.max(self.pill_rect.h) + 8.0,
            )
            .contains(lx, ly);
        let inside = self.launchpad_open
            || (self.osd_banner.is_none() && self.satellite_rect.inset(-4.0, -4.0).contains(lx, ly))
            || self.pill_rect.inset(-4.0, -2.0).contains(lx, ly)
            || self.bubble_rect.inset(-4.0, -4.0).contains(lx, ly)
            || (self.resident_rect.w > 1.0 && self.resident_rect.inset(-4.0, -4.0).contains(lx, ly))
            || wing_corridor;
        self.win.set_click_through(!inside);
    }

    pub fn contains_screen_point(&self, gx_phys: i32, gy_phys: i32) -> bool {
        let scale = self.win.dpi_scale.max(0.5);
        let lx = gx_phys as f32 / scale - self.win.x as f32 / scale;
        let ly = gy_phys as f32 / scale - self.win.y as f32 / scale;
        (self.launchpad_open && self.pill_rect.inset(-6.0, -6.0).contains(lx, ly))
            || (self.osd_banner.is_none() && self.satellite_rect.inset(-4.0, -4.0).contains(lx, ly))
            || self.pill_rect.inset(-4.0, -4.0).contains(lx, ly)
            || self.bubble_rect.inset(-4.0, -4.0).contains(lx, ly)
            || (self.resident_rect.w > 1.0 && self.resident_rect.inset(-4.0, -4.0).contains(lx, ly))
    }

    pub fn handle_events(&mut self, actions: &mut Vec<AppAction>) -> Option<bool> {
        let mut tray_click = None;
        for ev in self.win.drain_events() {
            match ev {
                WindowEvent::TrayClick { right } => {
                    tray_click = Some(right);
                }
                WindowEvent::PointerMove { x, y } => {
                    self.hover_pos = Some((x, y));
                    if let Some((start_x, ref mut cur_x)) = self.launchpad_swipe {
                        *cur_x = x;
                        let stride = (self.launchpad_grid_w + 48.0).max(240.0);
                        let max_p = self.launchpad_total_pages.saturating_sub(1) as f32;
                        let raw = (self.launchpad_page as f32 - (x - start_x) / stride)
                            .clamp(-0.22, max_p + 0.22);
                        self.launchpad_page_spring.snap(raw);
                    } else if let Some((_, _, start, ref mut cur, ref mut moved)) = self.launchpad_drag {
                        *cur = (x, y);
                        if (x - start.0).hypot(y - start.1) > 8.0 {
                            *moved = true;
                        }
                    }
                    self.dirty = true;
                }
                WindowEvent::PointerLeave => {
                    self.hover_pos = None;
                    self.dirty = true;
                }
                WindowEvent::PointerUp {
                    x,
                    y,
                    button: MouseButton::Left,
                } => {
                    if self.launchpad_open {
                        if let Some((start_x, end_x)) = self.launchpad_swipe.take() {
                            let dx = end_x - start_x;
                            let threshold = (self.launchpad_grid_w * 0.16).max(80.0);
                            if dx < -threshold && self.launchpad_page + 1 < self.launchpad_total_pages {
                                self.launchpad_page += 1;
                                self.launchpad_selected = 0;
                            } else if dx > threshold && self.launchpad_page > 0 {
                                self.launchpad_page -= 1;
                                self.launchpad_selected = 0;
                            }
                            self.dirty = true;
                        } else if let Some((from_path, _name, _start, _cur, moved)) = self.launchpad_drag.take() {
                            if moved {
                                if let Some((_, to_path)) = self.launchpad_hits.iter().find(|(r, _)| r.contains(x, y)) {
                                    if !to_path.eq_ignore_ascii_case(&from_path) {
                                        actions.push(AppAction::LaunchpadReorder {
                                            from_path,
                                            to_path: to_path.clone(),
                                        });
                                    }
                                }
                            } else if !self.launchpad_customizing {
                                actions.push(AppAction::LaunchpadLaunch(from_path));
                                self.close_launchpad();
                            }
                            self.dirty = true;
                        }
                    }
                }
                WindowEvent::PointerDown {
                    x,
                    y,
                    button: MouseButton::Left,
                } => {
                    if self.launchpad_open {
                        // Clear button inside search capsule
                        if !self.launchpad_query.is_empty() && self.launchpad_search_clear_rect.contains(x, y) {
                            self.launchpad_query.clear();
                            self.launchpad_selected = 0;
                            self.launchpad_page = 0;
                            self.win.focus_for_input();
                            self.dirty = true;
                            continue;
                        }
                        // Search capsule click ensures immediate keyboard / IME focus
                        if self.launchpad_search_rect.contains(x, y) {
                            self.win.focus_for_input();
                            self.dirty = true;
                            continue;
                        }
                        // First check customization/page UI controls
                        if let Some((_, ui_hit)) = self.launchpad_ui_hits.iter().find(|(r, _)| r.contains(x, y)).cloned() {
                            match ui_hit {
                                LaunchpadUiHit::ToggleCustomize => {
                                    self.launchpad_customizing = !self.launchpad_customizing;
                                    self.launchpad_picker_open = false;
                                    self.launchpad_drag = None;
                                    self.dirty = true;
                                }
                                LaunchpadUiHit::TogglePicker => {
                                    self.launchpad_picker_open = !self.launchpad_picker_open;
                                    self.launchpad_picker_scroll = 0;
                                    self.launchpad_drag = None;
                                    self.launchpad_swipe = None;
                                    if self.launchpad_picker_open {
                                        self.launchpad_customizing = false;
                                        let icon_px = (32.0 * self.win.dpi_scale.max(0.5)).round().clamp(32.0, 64.0) as i32;
                                        let _ = self.lp_cmd_tx.send(LpWorkerCmd::ScanCatalog { icon_px });
                                    } else {
                                        self.launchpad_query.clear();
                                    }
                                    self.win.focus_for_input();
                                    self.dirty = true;
                                }
                                LaunchpadUiHit::PagePrev => {
                                    if self.launchpad_page > 0 {
                                        self.launchpad_page -= 1;
                                        self.launchpad_selected = 0;
                                        self.dirty = true;
                                    }
                                }
                                LaunchpadUiHit::PageNext => {
                                    if self.launchpad_page + 1 < self.launchpad_total_pages {
                                        self.launchpad_page += 1;
                                        self.launchpad_selected = 0;
                                        self.dirty = true;
                                    }
                                }
                                LaunchpadUiHit::PageSelect(p) => {
                                    self.launchpad_page = p.min(self.launchpad_total_pages.saturating_sub(1));
                                    self.launchpad_selected = 0;
                                    self.dirty = true;
                                }
                                LaunchpadUiHit::RemoveApp(path) => {
                                    actions.push(AppAction::LaunchpadHideOrRemove(path));
                                    self.dirty = true;
                                }
                                LaunchpadUiHit::Action(act) => {
                                    actions.push(act);
                                    self.dirty = true;
                                }
                            }
                            continue;
                        }
                        if let Some((_, path)) = self.launchpad_hits.iter().find(|(r, _)| r.contains(x, y)).cloned() {
                            let label = self
                                .launchpad_apps
                                .iter()
                                .find(|a| a.path.eq_ignore_ascii_case(&path))
                                .map(|a| a.name.clone())
                                .unwrap_or_default();
                            // Arm drag-reorder (click without dragging launches app outside customize mode)
                            self.win.focus_for_input();
                            self.launchpad_drag = Some((path, label, (x, y), (x, y), false));
                            self.dirty = true;
                        } else if !self.pill_rect.contains(x, y) {
                            self.close_launchpad();
                        } else {
                            self.win.focus_for_input();
                            if self.launchpad_total_pages > 1 && self.launchpad_query.is_empty() {
                                self.launchpad_swipe = Some((x, x));
                            }
                        }
                        continue;
                    }
                    if self.satellite_rect.contains(x, y) {
                        self.toggle_launchpad();
                        continue;
                    }
                    if !self.expanded && self.resident_weather_rect.w > 1.0 && self.resident_weather_rect.contains(x, y) {
                        self.active_tab = "weather".into();
                        self.expanded = true;
                        self.dirty = true;
                        continue;
                    }
                    if !self.expanded && self.resident_bt_rect.w > 1.0 && self.resident_bt_rect.contains(x, y) {
                        self.active_tab = "bt".into();
                        self.expanded = true;
                        self.dirty = true;
                        continue;
                    }
                    if self.lan_offer.is_some() {
                        if let Some(hit) = self.hits.iter().find(|h| h.rect.contains(x, y)) {
                            actions.push(hit.action.clone());
                        }
                        continue;
                    }
                    if !self.expanded {
                        if let Some(hit) = self.hits.iter().find(|h| h.rect.contains(x, y)) {
                            actions.push(hit.action.clone());
                            continue;
                        }
                    }
                    if self.bubble_rect.contains(x, y) {
                        if let Some(activity) = &self.secondary_activity {
                            self.manual_override = Some(activity.kind.clone());
                            if self.expanded { self.active_tab = activity.tab.clone(); }
                            self.dirty = true;
                        }
                        continue;
                    }
                    if !self.pill_rect.contains(x, y) {
                        if self.expanded {
                            self.expanded = false;
                            self.notif_selected = None;
                            self.dirty = true;
                        }
                        continue;
                    }
                    if !self.expanded {
                        self.expanded = true;
                        self.dirty = true;
                        continue;
                    }
                    // Tab switch (non-bouncing content cross-fade + flowing mercury pill)
                    if let Some((_, tid)) = self.tab_hits.iter().find(|(r, _)| r.contains(x, y)) {
                        let next_tab = tid.clone();
                        if next_tab != self.active_tab {
                            let old_idx = self.tab_hits.iter().position(|(_, id)| *id == self.active_tab).unwrap_or(0);
                            let new_idx = self.tab_hits.iter().position(|(_, id)| *id == next_tab).unwrap_or(0);
                            self.tab_slide_dir = if new_idx >= old_idx { 1.0 } else { -1.0 };
                            self.prev_tab = Some(self.active_tab.clone());
                            self.active_tab = next_tab;
                            self.tab_trans_spring.snap(0.0);
                            self.tab_trans_spring.set_target(1.0);
                            self.tab_label_spring.snap(0.0);
                            self.tab_label_spring.set_target(1.0);
                            // Keep tab_pill_x / tab_pill_w live velocity so rapid switches bend smoothly mid-flight!
                        }
                        if self.active_tab != "notif" {
                            self.notif_selected = None;
                            self.notif_scroll_row = 0;
                        }
                        self.dirty = true;
                        continue;
                    }
                    // Interactive button inside expanded island
                    if let Some(hit) = self.hits.iter().find(|h| h.rect.contains(x, y)) {
                        actions.push(hit.action.clone());
                        continue;
                    }
                }
                WindowEvent::PointerDown {
                    button: MouseButton::Right,
                    x, y,
                } => {
                    if self.launchpad_open {
                        if let Some((_, path)) = self.launchpad_hits.iter().find(|(r, _)| r.contains(x, y)) {
                            actions.push(AppAction::LaunchpadTogglePin(path.clone()));
                        }
                        continue;
                    }
                    self.expanded = !self.expanded;
                    if !self.expanded {
                        self.notif_selected = None;
                    }
                    self.dirty = true;
                }
                WindowEvent::Char { ch } if self.launchpad_open && !ch.is_control() => {
                    self.launchpad_query.push(ch);
                    self.launchpad_selected = 0;
                    self.launchpad_page = 0;
                    self.launchpad_picker_scroll = 0;
                    self.dirty = true;
                }
                WindowEvent::KeyDown { vk } if self.launchpad_open => {
                    match vk {
                        0x1B => {
                            if !self.launchpad_query.is_empty() {
                                self.launchpad_query.clear();
                                self.launchpad_selected = 0;
                                self.launchpad_page = 0;
                                self.launchpad_picker_scroll = 0;
                            } else if self.launchpad_picker_open {
                                self.launchpad_picker_open = false;
                                self.launchpad_picker_scroll = 0;
                            } else if self.launchpad_customizing {
                                self.launchpad_customizing = false;
                                self.launchpad_drag = None;
                            } else {
                                self.close_launchpad();
                            }
                        }
                        0x08 => { self.launchpad_query.pop(); self.launchpad_selected = 0; self.launchpad_page = 0; }
                        0x2E => { self.launchpad_query.clear(); self.launchpad_selected = 0; self.launchpad_page = 0; }
                        0x21 => {
                            // PageUp
                            if self.launchpad_page > 0 {
                                self.launchpad_page -= 1;
                                self.launchpad_selected = 0;
                            }
                        }
                        0x22 => {
                            // PageDown
                            if self.launchpad_page + 1 < self.launchpad_total_pages {
                                self.launchpad_page += 1;
                                self.launchpad_selected = 0;
                            }
                        }
                        0x25 => {
                            if self.launchpad_query.is_empty() && self.launchpad_total_pages > 1 {
                                self.launchpad_page = self.launchpad_page.saturating_sub(1);
                                self.launchpad_selected = 0;
                            } else if self.launchpad_selected == 0 && self.launchpad_page > 0 {
                                self.launchpad_page -= 1;
                            } else {
                                self.launchpad_selected = self.launchpad_selected.saturating_sub(1);
                            }
                        }
                        0x27 => {
                            if self.launchpad_query.is_empty() && self.launchpad_total_pages > 1 {
                                if self.launchpad_page + 1 < self.launchpad_total_pages {
                                    self.launchpad_page += 1;
                                    self.launchpad_selected = 0;
                                }
                            } else if self.launchpad_selected + 1 >= self.launchpad_hits.len()
                                && self.launchpad_page + 1 < self.launchpad_total_pages
                            {
                                self.launchpad_page += 1;
                                self.launchpad_selected = 0;
                            } else {
                                self.launchpad_selected = (self.launchpad_selected + 1).min(self.launchpad_hits.len().saturating_sub(1));
                            }
                        }
                        0x26 => self.launchpad_selected = self.launchpad_selected.saturating_sub(7),
                        0x28 => self.launchpad_selected = (self.launchpad_selected + 7).min(self.launchpad_hits.len().saturating_sub(1)),
                        0x0D => {
                            if let Some((_, path)) = self.launchpad_hits.get(self.launchpad_selected) {
                                actions.push(AppAction::LaunchpadLaunch(path.clone()));
                                self.close_launchpad();
                            }
                        }
                        _ => {}
                    }
                    self.dirty = true;
                }
                WindowEvent::Deactivated if self.launchpad_open && !self.launchpad_customizing && !self.launchpad_picker_open => {
                    self.close_launchpad();
                }
                WindowEvent::Wheel { delta, .. } => {
                    if self.launchpad_open && self.launchpad_picker_open && delta != 0 {
                        let visible_rows = 5usize;
                        let total = filter_apps(&self.launchpad_catalog, &self.launchpad_query).len();
                        let total_rows = total.div_ceil(2);
                        let max_scroll = total_rows.saturating_sub(visible_rows);
                        if delta < 0 {
                            self.launchpad_picker_scroll = (self.launchpad_picker_scroll + 1).min(max_scroll);
                        } else {
                            self.launchpad_picker_scroll = self.launchpad_picker_scroll.saturating_sub(1);
                        }
                        self.dirty = true;
                    } else if self.launchpad_open && delta != 0 && self.launchpad_total_pages > 1 && self.launchpad_query.is_empty() {
                        // Scroll down (negative delta) moves forward (+1 page); debounce rapid trackpad ticks.
                        let dir_delta = -(delta as i32);
                        if (self.launchpad_wheel_accum > 0 && dir_delta < 0)
                            || (self.launchpad_wheel_accum < 0 && dir_delta > 0)
                        {
                            self.launchpad_wheel_accum = 0;
                        }
                        self.launchpad_wheel_accum += dir_delta;
                        if self.launchpad_wheel_accum.abs() >= 100
                            && self.launchpad_last_page_turn.elapsed() >= Duration::from_millis(220)
                        {
                            let step = if self.launchpad_wheel_accum > 0 { 1 } else { -1 };
                            let next = (self.launchpad_page as i32 + step)
                                .clamp(0, self.launchpad_total_pages.saturating_sub(1) as i32) as usize;
                            if next != self.launchpad_page {
                                self.launchpad_page = next;
                                self.launchpad_selected = 0;
                                self.launchpad_last_page_turn = Instant::now();
                                self.dirty = true;
                            }
                            self.launchpad_wheel_accum = 0;
                        }
                    } else if self.expanded
                        && self.active_tab == "notif"
                        && self.notif_selected.is_none()
                        && delta != 0
                    {
                        if delta < 0 && self.notif_scroll_row < self.notif_max_row {
                            self.notif_scroll_row += 1;
                            self.dirty = true;
                        } else if delta > 0 && self.notif_scroll_row > 0 {
                            self.notif_scroll_row -= 1;
                            self.dirty = true;
                        }
                    }
                }
                WindowEvent::HWheel { delta, .. } => {
                    if self.launchpad_open && delta != 0 && self.launchpad_total_pages > 1 && self.launchpad_query.is_empty() {
                        let dir_delta = delta as i32;
                        if (self.launchpad_wheel_accum > 0 && dir_delta < 0)
                            || (self.launchpad_wheel_accum < 0 && dir_delta > 0)
                        {
                            self.launchpad_wheel_accum = 0;
                        }
                        self.launchpad_wheel_accum += dir_delta;
                        if self.launchpad_wheel_accum.abs() >= 100
                            && self.launchpad_last_page_turn.elapsed() >= Duration::from_millis(220)
                        {
                            let step = if self.launchpad_wheel_accum > 0 { 1 } else { -1 };
                            let next = (self.launchpad_page as i32 + step)
                                .clamp(0, self.launchpad_total_pages.saturating_sub(1) as i32) as usize;
                            if next != self.launchpad_page {
                                self.launchpad_page = next;
                                self.launchpad_selected = 0;
                                self.launchpad_last_page_turn = Instant::now();
                                self.dirty = true;
                            }
                            self.launchpad_wheel_accum = 0;
                        }
                    }
                }
                WindowEvent::DroppedFiles(paths) => {
                    if self.launchpad_open {
                        actions.push(AppAction::LaunchpadAddFiles(paths));
                    } else {
                        actions.push(AppAction::IslandShelfAdd(paths));
                        self.expanded = true;
                        self.active_tab = "shelf".into();
                    }
                    self.dirty = true;
                }
                _ => {}
            }
        }
        tray_click
    }

    pub fn runtime_state(&self, cfg: &MacDeskConfig, snap: &AppSnapshot) -> IslandRuntimeState {
        IslandRuntimeState {
            media: snap.media.clone(),
            timer_running: self.timer_active,
            timer_remaining_sec: self.timer_remaining_sec,
            timer_total_sec: self.timer_total_sec,
            notif_unread: snap.notifications.len(),
            dnd: cfg.notifications.dnd,
            keep_awake: snap.keep_awake,
            night_shift: cfg.night_shift.enabled,
            desktop_icons_visible: snap.desktop_icons_visible,
            dark_mode: snap.dark_mode_os,
            cam_in_use: snap.cam_in_use,
            mic_in_use: snap.mic_in_use,
            net_rx_bps: snap.stats.net_rx_bps,
            shelf_files: self.shelf_files.clone(),
            note: cfg.island.note.clone(),
            ai_compact_text: snap.ai_quota.compact_text.clone(),
            ai_has_data: snap.ai_quota.has_data,
            ai_is_low: snap.ai_quota.is_low,
            bluetooth_devices: snap.bluetooth_devices.clone(),
            weather: snap.weather.clone(),
        }
    }

    pub fn tick(&mut self, dt: f32, cfg: &MacDeskConfig, snap: &AppSnapshot) -> bool {
        if !is_island_visible(&cfg.island) || snap.fullscreen_active {
            self.win.hide_and_release();
            self.dirty = false;
            return false;
        }
        let mut animating = false;
        if let Some((_, expires_at)) = &self.lan_completed {
            if Instant::now() >= *expires_at {
                self.lan_completed = None;
                self.dirty = true;
            }
        }
        if let Some(expires_at) = self.lan_failed_until {
            if Instant::now() >= expires_at {
                self.lan_failed_until = None;
                self.dirty = true;
            }
        }
        if let Some(ref osd) = self.osd_banner {
            if Instant::now() >= osd.expires_at {
                self.osd_banner = None;
                self.dirty = true;
            } else if osd.kind == BannerKind::TimerDone
                || (matches!(
                    osd.kind,
                    BannerKind::Charging
                        | BannerKind::CapsLock
                        | BannerKind::NumLock
                        | BannerKind::ImeSwitch
                        | BannerKind::BtLow
                        | BannerKind::BtConnected
                        | BannerKind::WindowMinimized
                ) && osd.triggered_at.elapsed() < Duration::from_millis(520))
            {
                self.dirty = true;
                animating = true;
            }
        }
        if !self.battery_sampled {
            self.battery_sampled = true;
            self.previous_charging = snap.stats.battery_charging;
            self.low_battery_20_announced = snap.stats.has_battery && snap.stats.battery_pct <= 20;
            self.low_battery_10_announced = snap.stats.has_battery && snap.stats.battery_pct <= 10;
        } else if snap.stats.has_battery {
            if !self.previous_charging && snap.stats.battery_charging {
                let now = Instant::now();
                self.osd_banner = Some(IslandOsdBanner { label: "充电中".into(), pct: snap.stats.battery_pct, muted: false, active: true, badge: format!("{}%", snap.stats.battery_pct), kind: BannerKind::Charging, icon_key: String::new(), bt_kind: BtDeviceKind::Other, device_id: String::new(), has_pct: true, triggered_at: now, expires_at: now + std::time::Duration::from_millis(2500) });
                self.dirty = true;
            } else if !snap.stats.battery_charging && snap.stats.battery_pct <= 10 && !self.low_battery_10_announced {
                self.low_battery_10_announced = true;
                self.low_battery_20_announced = true;
                let now = Instant::now();
                self.osd_banner = Some(IslandOsdBanner { label: "电量偏低".into(), pct: snap.stats.battery_pct, muted: false, active: false, badge: format!("{}%", snap.stats.battery_pct), kind: BannerKind::LowBattery, icon_key: String::new(), bt_kind: BtDeviceKind::Other, device_id: String::new(), has_pct: true, triggered_at: now, expires_at: now + std::time::Duration::from_millis(2500) });
                self.dirty = true;
            } else if !snap.stats.battery_charging && snap.stats.battery_pct <= 20 && !self.low_battery_20_announced {
                self.low_battery_20_announced = true;
                let now = Instant::now();
                self.osd_banner = Some(IslandOsdBanner { label: "电量偏低".into(), pct: snap.stats.battery_pct, muted: false, active: false, badge: format!("{}%", snap.stats.battery_pct), kind: BannerKind::LowBattery, icon_key: String::new(), bt_kind: BtDeviceKind::Other, device_id: String::new(), has_pct: true, triggered_at: now, expires_at: now + std::time::Duration::from_millis(2500) });
                self.dirty = true;
            }
            if snap.stats.battery_pct > 23 { self.low_battery_20_announced = false; }
            if snap.stats.battery_pct > 13 { self.low_battery_10_announced = false; }
            self.previous_charging = snap.stats.battery_charging;
        } else {
            self.previous_charging = false;
        }
        if self.timer_running && self.last_timer_tick.elapsed().as_secs() >= 1 {
            self.last_timer_tick = Instant::now();
            if self.timer_remaining_sec > 0 {
                self.timer_remaining_sec -= 1;
                if self.timer_remaining_sec == 0 {
                    self.timer_running = false;
                    self.timer_active = false;
                    let now = Instant::now();
                    self.osd_banner = Some(IslandOsdBanner { label: "时间到".into(), pct: 100, muted: false, active: true, badge: String::new(), kind: BannerKind::TimerDone, icon_key: String::new(), bt_kind: BtDeviceKind::Other, device_id: String::new(), has_pct: false, triggered_at: now, expires_at: now + std::time::Duration::from_secs(3) });
                }
            } else {
                self.timer_running = false;
                self.last_timer_tick = Instant::now();
            }
            self.dirty = true;
        } else if !self.timer_running {
            self.last_timer_tick = Instant::now();
        }

        // Drain background Launchpad scan / icon extraction results (zero UI blocking)
        while let Ok(msg) = self.lp_msg_rx.try_recv() {
            match msg {
                LpWorkerMsg::ScanDone { apps, dock_order, files, has_mdf } => {
                    self.launchpad_apps = apps;
                    self.launchpad_dock_order = dock_order;
                    self.launchpad_files = files;
                    self.lp_has_mdf = has_mdf;
                    self.launchpad_last_scan = Some(Instant::now());
                    self.lp_scan_inflight = false;
                    self.dirty = true;
                }
                LpWorkerMsg::CatalogDone(catalog) => {
                    self.launchpad_catalog = catalog;
                    self.dirty = true;
                }
                LpWorkerMsg::IconsReady => {
                    self.lp_icon_inflight.clear();
                    if self.launchpad_open {
                        self.dirty = true;
                    }
                }
            }
        }
        let st = self.runtime_state(cfg, snap);
        if self.launchpad_open
            && (self.launchpad_opened_at.elapsed() < Duration::from_millis(450)
                || self.launchpad_customizing
                || self.launchpad_drag.is_some()
                || self.launchpad_swipe.is_some())
        {
            self.dirty = true;
            animating = true;
        }
        // Smooth Launchpad page transition spring (paused during 1:1 drag swipe)
        if self.launchpad_swipe.is_none() {
            self.launchpad_page_spring.set_target(self.launchpad_page as f32);
            if self.launchpad_page_spring.step(dt) {
                self.dirty = true;
                animating = true;
            }
        }
        // Apple OSD smooth value + rubber-band stretch + icon wave pulse springs
        self.osd_stretch_spring.set_target(0.0);
        self.osd_pulse_spring.set_target(0.0);
        if self.osd_banner.is_some() {
            if self.osd_pct_spring.step(dt) {
                self.dirty = true;
                animating = true;
            }
            if self.osd_stretch_spring.step(dt) {
                self.dirty = true;
                animating = true;
            }
            if self.osd_pulse_spring.step(dt) {
                self.dirty = true;
                animating = true;
            }
        }
        self.minimize_swallow_spring.set_target(0.0);
        if self.minimize_swallow_spring.step(dt) {
            self.dirty = true;
            animating = true;
        }
        if !self.minimized_windows.is_empty()
            && self.minimize_prune_at.elapsed() >= Duration::from_secs(1)
        {
            self.minimize_prune_at = Instant::now();
            let before = self.minimized_windows.len();
            self.minimized_windows
                .retain(|w| moonisle_win32::minimize_watch::is_window_minimized(w.hwnd));
            if self.minimized_windows.len() != before {
                self.dirty = true;
            }
        }
        // Subtle Apple compact pill hover wake ("先轻轻鼓一下，像被戳醒了")
        let hovering_compact_pill = !self.expanded
            && !self.launchpad_open
            && self.osd_banner.is_none()
            && self.hover_pos.is_some_and(|(hx, hy)| self.pill_rect.contains(hx, hy));
        self.hover_expand_spring.stiffness = 260.0;
        self.hover_expand_spring.damping = 19.5;
        self.hover_expand_spring
            .set_target(if hovering_compact_pill { 1.0 } else { 0.0 });
        if self.hover_expand_spring.step(dt) {
            self.dirty = true;
            animating = true;
        }
        let activities = resolve_activities(&cfg.island, &st);
        let signature: Vec<_> = activities.iter().map(|a| a.kind.clone()).collect();
        if signature != self.activity_signature {
            self.activity_signature = signature;
            self.manual_override = None;
            self.dirty = true;
        }
        let primary_index = self.manual_override.as_ref()
            .and_then(|kind| activities.iter().position(|a| &a.kind == kind))
            .unwrap_or(0);
        let mut slot = activities.get(primary_index).cloned()
            .unwrap_or_else(|| resolve_compact_slot(&cfg.island, &st));
        let lan_active = self.lan_offer.is_some()
            || self.lan_progress.is_some()
            || self.lan_completed.is_some()
            || self.lan_failed_until.is_some();
        if lan_active {
            slot.kind = ActivityKind::LanTransfer;
            slot.slot = "lanTransfer".into();
            slot.width = 320.0;
            slot.badge_text = "局域网传输".into();
        }
        let res = ResidentLayout::resolve(cfg, snap);
        let hover_split_eligible = cfg.island.resident_hover_reveal
            && !self.expanded
            && !self.launchpad_open
            && self.osd_banner.is_none()
            && !lan_active
            && slot.slot != "idle"
            && res.content_w > 0.0;
        let cursor_pt = self.hover_pos.or(self.global_cursor_local);
        let hover_on_resident = cursor_pt.is_some_and(|(hx, hy)| {
            let halo = RectF::new(
                self.pill_rect.x - 18.0,
                self.pill_rect.y - 4.0,
                self.pill_rect.w + 18.0,
                self.pill_rect.h + 8.0,
            );
            let corridor = self.resident_wing_rect.w > 1.0
                && RectF::new(
                    self.resident_wing_rect.x - 6.0,
                    self.resident_wing_rect.y.min(self.pill_rect.y) - 6.0,
                    (self.pill_rect.right() - self.resident_wing_rect.x) + 12.0,
                    self.resident_wing_rect.h.max(self.pill_rect.h) + 12.0,
                )
                .contains(hx, hy);
            halo.contains(hx, hy) || corridor
        });
        if !hover_split_eligible {
            self.resident_hover_inside = false;
            self.resident_split_target = false;
            self.resident_hover_state_at = Instant::now();
        } else {
            if hover_on_resident != self.resident_hover_inside {
                self.resident_hover_inside = hover_on_resident;
                self.resident_hover_state_at = Instant::now();
            }
            if let Some(next) = moonisle_core::island_model::resident_hover_split_target(
                &cfg.island,
                hover_split_eligible,
                self.resident_hover_inside,
                self.resident_split_target,
                self.resident_hover_state_at.elapsed(),
            ) {
                self.resident_split_target = next;
                self.resident_hover_state_at = Instant::now();
                self.dirty = true;
            }
        }
        if self.expanded || self.launchpad_open || self.osd_banner.is_some() || lan_active {
            if self.resident_split_spring.value != 0.0 || self.resident_bloom_spring.value != 0.0 {
                self.resident_split_spring.snap(0.0);
                self.resident_bloom_spring.snap(0.0);
                self.resident_wing_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
                self.dirty = true;
            }
        } else {
            let want_split = hover_split_eligible && self.resident_split_target;
            if want_split {
                self.resident_split_spring.stiffness = 250.0;
                self.resident_split_spring.damping = 20.5;
                self.resident_split_spring.set_target(1.0);
                self.resident_bloom_spring.stiffness = 230.0;
                self.resident_bloom_spring.damping = 21.0;
                self.resident_bloom_spring.set_target(
                    if self.resident_split_spring.value > 0.34 {
                        1.0
                    } else {
                        0.0
                    },
                );
            } else {
                self.resident_split_spring.stiffness = 285.0;
                self.resident_split_spring.damping = 28.5;
                self.resident_split_spring.set_target(0.0);
                self.resident_bloom_spring.stiffness = 380.0;
                self.resident_bloom_spring.damping = 32.0;
                self.resident_bloom_spring.set_target(0.0);
            }
            if self.resident_split_spring.step(dt) {
                self.dirty = true;
                animating = true;
            }
            if self.resident_bloom_spring.step(dt) {
                self.dirty = true;
                animating = true;
            }
        }
        let next_secondary = activities.iter().enumerate()
            .find(|(i, _)| *i != primary_index)
            .map(|(_, activity)| activity.clone());
        // Allow detached secondary bubble during compact timer too (26 Mac dual Live Activities).
        let has_secondary = next_secondary.is_some();
        if has_secondary { self.secondary_activity = next_secondary; }
        // Lively metaball bubble detach/merge with subtle post-snap wobble
        self.bubble_spring.stiffness = 215.0;
        self.bubble_spring.damping = 14.8;
        self.bubble_spring.set_target(if has_secondary && self.osd_banner.is_none() { 1.0 } else { 0.0 });
        if self.bubble_spring.step(dt) { self.dirty = true; animating = true; }
        if self.bubble_spring.value < 0.02 && self.bubble_spring.target == 0.0 {
            self.secondary_activity = None;
        }
        let finder = finder_bar_snapshot();
        let finder_changed = take_finder_bar_changed();
        if finder_changed { self.dirty = true; }
        if finder.visible {
            if finder_changed || !self.finder_was_visible { self.win.bring_to_topmost(); }
            self.finder_was_visible = true;
        } else {
            self.finder_was_visible = false;
        }
        // Always keep TOPMOST watchdog active (even when MyDockFinder is visible) so the Finder bar never covers the island.
        if self.last_topmost_tick.elapsed() >= std::time::Duration::from_millis(450) {
            self.last_topmost_tick = Instant::now();
            self.win.bring_to_topmost();
        }
        let karaoke_active = self.expanded
            && self.active_tab == "media"
            && st.media.playing
            && self.osd_banner.is_none();

        if st.media.active {
            let target_pos = if st.media.playing {
                self.media_anchor_pos + self.media_anchor_at.elapsed().as_secs_f64()
            } else {
                self.media_anchor_pos
            };
            let clamped = if st.media.dur_sec > 1.0 {
                target_pos.clamp(0.0, st.media.dur_sec)
            } else {
                target_pos.max(0.0)
            };
            let diff = clamped - self.media_render_pos;
            if diff.abs() > 0.35 || diff.abs() < 0.001 {
                self.media_render_pos = clamped;
            } else {
                self.media_render_pos += diff * 0.25;
            }
        }

        let wave_active = st.media.playing
            && self.osd_banner.is_none()
            && ((slot.slot == "media" && !self.expanded)
                || (self.expanded && self.active_tab == "media"));
        if karaoke_active {
            let elapsed = self.last_wave_tick.elapsed().as_secs_f32();
            self.last_wave_tick = Instant::now();
            self.wave_phase = (self.wave_phase + elapsed * 7.5) % std::f32::consts::TAU;
            animating = true;
            self.dirty = true;
        } else if wave_active {
            if self.last_wave_tick.elapsed() >= std::time::Duration::from_millis(75) {
                let elapsed = self.last_wave_tick.elapsed().as_secs_f32();
                self.last_wave_tick = Instant::now();
                self.wave_phase = (self.wave_phase + elapsed * 7.5) % std::f32::consts::TAU;
                self.dirty = true;
            }
        }
        let detail_open =
            self.expanded && self.active_tab == "notif" && self.notif_selected.is_some();
        let logical_screen_w = self.screen_w as f32 / self.win.dpi_scale.max(0.5);
        let finder_vis = finder.visible;
        let is_notch_tick = cfg.island.placement == "notch" && !finder_vis;
        let res_content_w = res.content_w;
        let idle_width = if res_content_w > 0.0 {
            (res_content_w + 24.0).clamp(112.0, 224.0)
        } else {
            (logical_screen_w * 0.04).clamp(68.0, 112.0)
        };
        let swallow = self.minimize_swallow_spring.value.clamp(0.0, 1.0);
        let swallow_w = swallow * 14.0;
        let swallow_h = swallow * 4.5;
        let hover_w = self.hover_expand_spring.value * 9.0;
        let hover_h = self.hover_expand_spring.value * 2.6;
        let (target_w, target_h) = if self.lan_offer.is_some() {
            (436.0, 214.0)
        } else if self.lan_progress.is_some()
            || self.lan_completed.is_some()
            || self.lan_failed_until.is_some()
        {
            (320.0, 42.0)
        } else if self.osd_banner.is_some() {
            let stretch = self.osd_stretch_spring.value.clamp(-5.0, 12.0);
            (296.0 + stretch, if is_notch_tick { 38.0 } else { 40.0 })
        } else if self.expanded {
            if detail_open {
                (560.0, 304.0)
            } else if self.active_tab == "media" {
                (616.0, 204.0)
            } else if self.active_tab == "focus" {
                (568.0, 192.0)
            } else {
                (560.0, 204.0)
            }
        } else if self.launchpad_open {
            self.launchpad_panel_dims()
        } else if !self.expanded && slot.slot == "timer" {
            // Sleek Atoll / 26 Mac timer live activity capsule leaving room for detached music sphere.
            (((logical_screen_w * 0.22).clamp(336.0, 388.0) + hover_w + swallow_w).max(180.0), (40.0 + hover_h + swallow_h).max(28.0))
        } else {
            (
                (if slot.slot == "idle" {
                    idle_width + hover_w
                } else {
                    slot.width + hover_w
                } + swallow_w)
                    .max(68.0),
                ((if is_notch_tick { 34.0 } else { 32.0 }) + hover_h + swallow_h).max(28.0),
            )
        };

        let expanding = target_w > self.w_spring.value || target_h > self.h_spring.value;
        let lp_closing = !self.launchpad_open && (self.w_spring.value > 720.0 || self.h_spring.value > 330.0);
        // Decoupled width/height spring stagger: width spreads first, height drops half a beat later (1.5 Q-bounce).
        let ((w_stiff, w_damp), (h_stiff, h_damp)) = if lp_closing {
            ((310.0, 32.0), (350.0, 34.0))
        } else if self.launchpad_open {
            ((270.0, 23.0), (215.0, 21.0))
        } else if expanding {
            ((350.0, 22.5), (220.0, 19.2))
        } else {
            ((320.0, 31.5), (390.0, 35.5))
        };
        self.w_spring.stiffness = w_stiff;
        self.w_spring.damping = w_damp;
        self.h_spring.stiffness = h_stiff;
        self.h_spring.damping = h_damp;
        self.w_spring.set_target(target_w);
        self.h_spring.set_target(target_h);
        if self.w_spring.step(dt) {
            animating = true;
        }
        if self.h_spring.step(dt) {
            animating = true;
        }

        // Delayed content arrival ("内容迟到") & crisp pre-collapse exit ("内容先悄悄退场")
        let shell_open_frac = ((self.h_spring.value - 36.0) / 140.0).clamp(0.0, 1.0);
        let want_content = self.expanded
            && self.osd_banner.is_none()
            && !lan_active
            && !self.launchpad_open;
        if want_content {
            self.content_spring.stiffness = 280.0;
            self.content_spring.damping = 25.0;
            self.content_spring
                .set_target(if shell_open_frac > 0.24 { 1.0 } else { 0.0 });
        } else {
            self.content_spring.stiffness = 580.0;
            self.content_spring.damping = 40.0;
            self.content_spring.set_target(0.0);
        }
        if self.content_spring.step(dt) {
            animating = true;
        }
        if self.content_spring.value < 0.01 && !self.expanded {
            self.tab_pill_init = false;
        }

        // Mercury tab pill & non-bouncing cross-fade transitions (full mid-flight reversal)
        if self.tab_pill_x.step(dt) {
            animating = true;
        }
        if self.tab_pill_w.step(dt) {
            animating = true;
        }
        if self.tab_label_spring.step(dt) {
            animating = true;
        }
        if self.tab_trans_spring.step(dt) {
            animating = true;
        }
        if self.tab_trans_spring.value >= 0.96 && self.prev_tab.is_some() {
            self.prev_tab = None;
        }

        if animating {
            self.dirty = true;
        }
        animating
    }

    pub fn render(
        &mut self,
        gpu: &GpuDevice,
        cfg: &MacDeskConfig,
        snap: &AppSnapshot,
        theme: &Theme,
    ) {
        if !is_island_visible(&cfg.island) || snap.fullscreen_active {
            self.win.hide_and_release();
            self.dirty = false;
            return;
        }
        if let Some(id) = self.notif_selected {
            if !snap.notifications.iter().any(|n| n.id == id) {
                self.notif_selected = None;
                self.dirty = true;
            }
        }
        let finder = finder_bar_snapshot();
        let dpi = self.win.dpi_scale.max(0.5);
        let fallback_y_logical = match cfg.island.placement.as_str() {
            "below" => 34.0,
            "notch" => 0.0,
            _ => 4.0,
        };
        let fallback_y_phys = (fallback_y_logical * dpi).round() as i32;
        let base_y = if finder.visible {
            finder.rect.top + ((finder.rect.bottom - finder.rect.top) - (32.0 * dpi).round() as i32) / 2
        } else {
            fallback_y_phys
        };
        let lp_drop_logical = if finder.visible {
            (((finder.rect.bottom - base_y).max(0) as f32) / dpi) + 8.0
        } else {
            12.0
        };
        let (lp_w, lp_h) = self.launchpad_panel_dims();
        let lp_visual_active = self.launchpad_open
            || self.w_spring.value > 720.0
            || self.h_spring.value > 330.0;
        let is_notch_mode = cfg.island.placement == "notch" && !finder.visible && !lp_visual_active;
        let detail_open =
            self.expanded && self.active_tab == "notif" && self.notif_selected.is_some();
        let need_tall = self.expanded || self.h_spring.value > 58.0;
        let target_win_w = if lp_visual_active {
            (lp_w.ceil() as i32 + 24).max(Self::WIN_W)
        } else {
            Self::WIN_W
        };
        let target_win_h = if self.lan_offer.is_some() {
            Self::WIN_H_EXPANDED
        } else if lp_visual_active {
            (lp_h.ceil() as i32 + lp_drop_logical.ceil() as i32 + 24).max(380)
        } else if self.osd_banner.is_some() {
            Self::WIN_H_COMPACT
        } else if detail_open || self.h_spring.value > 248.0 {
            Self::WIN_H_EXPANDED_TALL
        } else if need_tall {
            Self::WIN_H_EXPANDED
        } else {
            Self::WIN_H_COMPACT
        };
        let phys_w = (target_win_w as f32 * dpi).round() as i32;
        self.win.set_bounds(
            (self.screen_w - phys_w) / 2,
            base_y,
            target_win_w,
            target_win_h,
        );
        self.win.show();
        self.win.bring_to_topmost();

        let st = self.runtime_state(cfg, snap);
        let activities = resolve_activities(&cfg.island, &st);
        let primary_index = self.manual_override.as_ref()
            .and_then(|kind| activities.iter().position(|a| &a.kind == kind))
            .unwrap_or(0);
        let slot = activities.get(primary_index).cloned()
            .unwrap_or_else(|| resolve_compact_slot(&cfg.island, &st));
        let lan_banner_active = self.lan_offer.is_some()
            || self.lan_progress.is_some()
            || self.lan_completed.is_some()
            || self.lan_failed_until.is_some();
        let compact_timer = !self.expanded && !self.launchpad_open && self.osd_banner.is_none() && !lan_banner_active && slot.slot == "timer";
        let secondary = activities.iter().enumerate()
            .find(|(i, _)| *i != primary_index)
            .map(|(_, activity)| activity.clone())
            .or_else(|| self.secondary_activity.clone())
            .filter(|_| self.osd_banner.is_none() && !self.launchpad_open && !lan_banner_active && self.bubble_spring.value > 0.02);
        let mut tabs = get_visible_tabs(&cfg.island);
        if !self.minimized_windows.is_empty() {
            let win_tab = IslandTab {
                id: "windows".into(),
                label: "窗口".into(),
            };
            if let Some(q_idx) = tabs.iter().position(|t| t.id == "quick") {
                tabs.insert(q_idx, win_tab);
            } else {
                tabs.push(win_tab);
            }
        }
        if !tabs.iter().any(|t| t.id == self.active_tab) {
            if let Some(first) = tabs.first() {
                self.active_tab = first.id.clone();
            }
        }

        let max_pw = if lp_visual_active { lp_w + 16.0 } else { 700.0 };
        let max_ph = if lp_visual_active { lp_h + 16.0 } else { 320.0 };
        let pw = self.w_spring.value.clamp(68.0, max_pw);
        let ph = self.h_spring.value.clamp(28.0, max_ph);
        let px = (target_win_w as f32 - pw) * 0.5;
        let lp_morph = if lp_visual_active {
            ((ph - 44.0) / (lp_h - 44.0).max(1.0)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let py = if is_notch_mode {
            0.0
        } else if lp_visual_active {
            2.0 * (1.0 - lp_morph) + lp_drop_logical * lp_morph
        } else {
            2.0
        };
        let pill = RectF::new(px, py, pw, ph);
        self.pill_rect = pill;
        let is_expanded = (self.expanded || self.content_spring.value > 0.03)
            && self.osd_banner.is_none()
            && !lan_banner_active
            && !self.launchpad_open
            && ph > 74.0;
        let content_alpha = self.content_spring.value.clamp(0.0, 1.0);
        let content_dy = (1.0 - content_alpha) * 9.0;
        let content_scale = 0.95 + 0.05 * content_alpha;
        let allow_expanded_hits = self.expanded && content_alpha > 0.20;
        let hover_t = self.hover_expand_spring.value.clamp(0.0, 1.0);
        let tab_label_p = self.tab_label_spring.value.clamp(0.0, 1.0);
        let tab_trans = self.tab_trans_spring.value.clamp(0.0, 1.0);
        let prev_tab_id = self.prev_tab.clone();
        let tab_slide_dir = self.tab_slide_dir;

        // Pre-compute mercury tab capsule target before entering `win.render` closure
        let hdr_pad_x_pre = if is_notch_mode { 32.0 } else { 18.0 };
        let mut active_tab_geom = (pill.x + hdr_pad_x_pre, 28.0_f32);
        {
            let mut pre_x = pill.x + hdr_pad_x_pre;
            for t in &tabs {
                let tw = if t.id == self.active_tab {
                    28.0 + 38.0 * tab_label_p
                } else {
                    28.0
                };
                if t.id == self.active_tab {
                    active_tab_geom = (pre_x, tw);
                }
                pre_x += tw + 6.0;
            }
        }
        if is_expanded {
            if !self.tab_pill_init {
                self.tab_pill_x.snap(active_tab_geom.0);
                self.tab_pill_w.snap(active_tab_geom.1);
                self.tab_pill_init = true;
            } else {
                self.tab_pill_x.set_target(active_tab_geom.0);
                self.tab_pill_w.set_target(active_tab_geom.1);
            }
        }
        let tab_pill_x_val = self.tab_pill_x.value;
        let tab_pill_w_val = self.tab_pill_w.value;
        let tab_pill_vel = self.tab_pill_x.velocity;
        let bubble_d = if is_expanded {
            36.0
        } else if compact_timer {
            38.0
        } else {
            34.0
        };
        let bubble_gap = if is_expanded { 10.0 } else { 8.0 };
        let bubble_x = pill.right() + bubble_gap - bubble_d * (1.0 - self.bubble_spring.value.clamp(0.0, 1.0));
        let bubble_y = if is_expanded {
            pill.y + 4.0
        } else {
            (pill.cy() - bubble_d * 0.5).max(1.0)
        };
        let bubble = RectF::new(bubble_x, bubble_y, bubble_d, bubble_d);
        self.bubble_rect = if secondary.is_some() && self.osd_banner.is_none() { bubble } else { RectF::new(0.0, 0.0, 0.0, 0.0) };
        let res = ResidentLayout::resolve(cfg, snap);
        let res_content_w = res.content_w;
        let wing_eligible = !is_expanded
            && !self.launchpad_open
            && self.osd_banner.is_none()
            && !lan_banner_active
            && slot.slot != "idle"
            && res_content_w > 0.0;
        let (split_raw, bloom_raw, split_vel) = if cfg.island.resident_hover_reveal {
            (
                self.resident_split_spring.value,
                self.resident_bloom_spring.value,
                self.resident_split_spring.velocity,
            )
        } else {
            (1.0, 1.0, 0.0)
        };
        let show_left_wing = wing_eligible && split_raw > 0.015;
        let full_lw = (res_content_w + 20.0).clamp(58.0, 208.0);
        let pad_x = ((full_lw - res_content_w) * 0.5).max(8.0);
        let left_wing_geom = show_left_wing.then(|| {
            compute_left_wing_geom(
                pill.x,
                pill.cy(),
                pill.h,
                is_notch_mode,
                full_lw,
                split_raw,
                bloom_raw,
                split_vel,
            )
        });
        let left_wing_rect = left_wing_geom
            .map(|g| RectF::new(g.x, g.y, g.w, g.h))
            .unwrap_or_else(|| RectF::new(0.0, 0.0, 0.0, 0.0));
        self.resident_wing_rect = left_wing_rect;
        let idle_inline_res = !is_expanded
            && !self.launchpad_open
            && self.osd_banner.is_none()
            && !lan_banner_active
            && slot.slot == "idle"
            && res_content_w > 0.0;
        if show_left_wing {
            let content_x = left_wing_rect.x + pad_x;
            let hover_ready = split_raw > 0.55 && bloom_raw > 0.45;
            self.resident_rect = if hover_ready {
                left_wing_rect
            } else {
                RectF::new(0.0, 0.0, 0.0, 0.0)
            };
            self.resident_weather_rect = if hover_ready && res.show_weather {
                RectF::new(content_x, left_wing_rect.y, res.w_weather, left_wing_rect.h)
            } else {
                RectF::new(0.0, 0.0, 0.0, 0.0)
            };
            self.resident_bt_rect = if hover_ready && !res.bt.is_empty() {
                let bx = content_x + res.w_weather + res.sep;
                RectF::new(bx, left_wing_rect.y, res.w_bt, left_wing_rect.h)
            } else {
                RectF::new(0.0, 0.0, 0.0, 0.0)
            };
        } else if idle_inline_res {
            self.resident_rect = pill;
            let sx = pill.cx() - res_content_w * 0.5;
            self.resident_weather_rect = if res.show_weather {
                RectF::new(sx, pill.y, res.w_weather, pill.h)
            } else {
                RectF::new(0.0, 0.0, 0.0, 0.0)
            };
            self.resident_bt_rect = if !res.bt.is_empty() {
                let bx = sx + res.w_weather + res.sep;
                RectF::new(bx, pill.y, res.w_bt, pill.h)
            } else {
                RectF::new(0.0, 0.0, 0.0, 0.0)
            };
        } else {
            self.resident_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
            self.resident_weather_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
            self.resident_bt_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
        }

        let sat_d = 30.0;
        let sat_x = if secondary.is_some() && self.osd_banner.is_none() { bubble.right() + 7.0 } else { pill.right() + 8.0 };
        let sat_y = (pill.cy() - sat_d * 0.5).max(1.0);
        self.satellite_rect = if is_expanded || self.osd_banner.is_some() || compact_timer || self.launchpad_open || lan_banner_active {
            RectF::new(0.0, 0.0, 0.0, 0.0)
        } else {
            RectF::new(sat_x, sat_y, sat_d, sat_d)
        };
        let osd_opt = self.osd_banner.clone();
        let timer_running = self.timer_running;
        let timer_remaining_sec = self.timer_remaining_sec;
        let timer_total_sec = self.timer_total_sec;
        let active_tab = self.active_tab.clone();
        let hover_pos = self.hover_pos;
        let wave_phase = self.wave_phase;
        let notif_selected = self.notif_selected;
        let notif_max_row = snap.notifications.len().saturating_sub(3);
        let notif_scroll_row = self.notif_scroll_row.min(notif_max_row);
        self.notif_scroll_row = notif_scroll_row;
        self.notif_max_row = notif_max_row;
        let mut hits = Vec::new();
        let mut tab_hits = Vec::new();
        let lp_cols = (cfg.launchpad.columns as usize).clamp(4, 9);
        let lp_rows = (cfg.launchpad.rows as usize).clamp(3, 6);
        let lp_icon_sz = cfg.launchpad.icon_size.clamp(38.0, 64.0);
        let lp_hide_names = cfg.launchpad.hide_app_names;
        let lp_customizing = self.launchpad_customizing;
        let lp_hidden_count = cfg.launchpad.hidden.len();
        let lp_has_dock_order = !self.launchpad_dock_order.is_empty();
        let lp_has_mdf = self.lp_has_mdf;
        let lp_source_mode = cfg.launchpad.source_mode.clone();
        let lp_using_custom_order = !cfg.launchpad.custom_order.is_empty();
        let lp_picker_open = self.launchpad_picker_open;
        let lp_picker_scroll = self.launchpad_picker_scroll;

        let page_size = (lp_cols * lp_rows).max(1);
        let mut missing_icons: Vec<(String, i32)> = Vec::new();
        let picker_icon_px = (32.0 * dpi).round().clamp(32.0, 64.0) as i32;
        let (lp_picker_items, lp_picker_total): (Vec<(String, String, bool, Option<_>)>, usize) =
            if self.launchpad_open && lp_picker_open {
                let filtered = filter_apps(&self.launchpad_catalog, &self.launchpad_query);
                let total = filtered.len();
                let visible_count = 10usize;
                let max_scroll = total.div_ceil(2).saturating_sub(5);
                let scroll = lp_picker_scroll.min(max_scroll);
                self.launchpad_picker_scroll = scroll;
                let items = filtered
                    .into_iter()
                    .skip(scroll * 2)
                    .take(visible_count)
                    .map(|app| {
                        let added = self
                            .launchpad_apps
                            .iter()
                            .any(|e| e.name.eq_ignore_ascii_case(&app.name) || e.path.eq_ignore_ascii_case(&app.path));
                        let bmp = match self.launchpad_icon_cache.get_cached(&app.path, picker_icon_px) {
                            Some(Some(icon)) => gpu.get_or_upload_bgra(
                                &format!("launchpad:{}@{picker_icon_px}", app.path),
                                icon.width,
                                icon.height,
                                &icon.pixels,
                            ),
                            Some(None) => None,
                            None => {
                                let k = format!("{}@{picker_icon_px}", app.path.to_ascii_lowercase());
                                if self.lp_icon_inflight.insert(k) {
                                    missing_icons.push((app.path.clone(), picker_icon_px));
                                }
                                None
                            }
                        };
                        (app.name.clone(), app.path.clone(), added, bmp)
                    })
                    .collect();
                (items, total)
            } else {
                (Vec::new(), 0)
            };
        let (lp_pages, lp_active_hits): (Vec<(usize, Vec<(String, String, bool, bool, Option<_>)>)>, Vec<(RectF, String)>) = if self.launchpad_open && !lp_picker_open {
            let dock_order: &[String] = if cfg.launchpad.sync_mydockfinder {
                &self.launchpad_dock_order
            } else {
                &[]
            };
            let lp_source = if self.launchpad_query.is_empty() {
                order_apps_with_preferences(
                    &self.launchpad_apps,
                    &cfg.launchpad.pinned,
                    &cfg.launchpad.custom_order,
                    dock_order,
                    &cfg.launchpad.hidden,
                    lp_customizing,
                )
            } else {
                filter_apps(&self.launchpad_apps, &self.launchpad_query)
            };
            let total_pages = lp_source.len().div_ceil(page_size).max(1);
            self.launchpad_total_pages = total_pages;
            self.launchpad_page = self.launchpad_page.min(total_pages - 1);
            let icon_px = (lp_icon_sz * dpi).round().clamp(48.0, 96.0) as i32;
            let max_p_f = (total_pages - 1) as f32;
            let (p_lo, p_hi) = if self.launchpad_query.is_empty() {
                let sv = self.launchpad_page_spring.value.clamp(0.0, max_p_f);
                (sv.floor() as usize, sv.ceil() as usize)
            } else {
                (0, 0)
            };
            let mut pages = Vec::with_capacity(p_hi - p_lo + 1);
            for p in p_lo..=p_hi {
                let skip = if self.launchpad_query.is_empty() { p * page_size } else { 0 };
                let mut items: Vec<_> = lp_source
                    .iter()
                    .skip(skip)
                    .take(page_size)
                    .map(|app| {
                        let pinned = cfg.launchpad.pinned.iter().any(|x| x.eq_ignore_ascii_case(&app.path));
                        let hidden = cfg.launchpad.hidden.iter().any(|x| x.eq_ignore_ascii_case(&app.path));
                        let bmp = match self.launchpad_icon_cache.get_cached(&app.path, icon_px) {
                            Some(Some(icon)) => gpu.get_or_upload_bgra(
                                &format!("launchpad:{}@{icon_px}", app.path),
                                icon.width,
                                icon.height,
                                &icon.pixels,
                            ),
                            Some(None) => None,
                            None => {
                                let k = format!("{}@{icon_px}", app.path.to_ascii_lowercase());
                                if self.lp_icon_inflight.insert(k) {
                                    missing_icons.push((app.path.clone(), icon_px));
                                }
                                None
                            }
                        };
                        (app.name.clone(), app.path.clone(), pinned, hidden, bmp)
                    })
                    .collect();
                if !self.launchpad_query.is_empty() && p == 0 {
                    for file in filter_apps(&self.launchpad_files, &self.launchpad_query)
                        .into_iter()
                        .take(page_size.saturating_sub(items.len()))
                    {
                        items.push((file.name.clone(), file.path.clone(), false, false, None));
                    }
                }
                pages.push((p, items));
            }
            // Quietly pre-warm adjacent page icons in background so page turns stay silky-smooth.
            if self.launchpad_query.is_empty() {
                for adj in [p_lo.saturating_sub(1), (p_hi + 1).min(total_pages - 1)] {
                    if adj < p_lo || adj > p_hi {
                        for app in lp_source.iter().skip(adj * page_size).take(page_size) {
                            if self.launchpad_icon_cache.get_cached(&app.path, icon_px).is_none() {
                                let k = format!("{}@{icon_px}", app.path.to_ascii_lowercase());
                                if self.lp_icon_inflight.insert(k) {
                                    missing_icons.push((app.path.clone(), icon_px));
                                }
                            }
                        }
                    }
                }
            }
            // Hits belong strictly to the active settled page
            let hit_skip = if self.launchpad_query.is_empty() { self.launchpad_page * page_size } else { 0 };
            let active_paths: Vec<String> = lp_source
                .iter()
                .skip(hit_skip)
                .take(page_size)
                .map(|a| a.path.clone())
                .collect();
            let lp_top_bar_h = if lp_customizing { 98.0 } else { 62.0 };
            let lp_bottom_h = 34.0;
            let lp_grid_x = pill.x + 36.0;
            let lp_grid_y = pill.y + lp_top_bar_h;
            let lp_grid_w = (pill.w - 72.0).max(200.0);
            let lp_grid_h = (pill.h - lp_top_bar_h - lp_bottom_h).max(160.0);
            let lp_cell_w = lp_grid_w / lp_cols as f32;
            let lp_cell_h = lp_grid_h / lp_rows as f32;
            let hits_out = active_paths
                .into_iter()
                .enumerate()
                .map(|(i, path)| {
                    let col = i % lp_cols;
                    let row = i / lp_cols;
                    let cell = RectF::new(
                        lp_grid_x + col as f32 * lp_cell_w,
                        lp_grid_y + row as f32 * lp_cell_h,
                        lp_cell_w,
                        lp_cell_h,
                    )
                    .inset(4.0, 2.0);
                    (cell, path)
                })
                .collect();
            (pages, hits_out)
        } else {
            (Vec::new(), Vec::new())
        };
        if !missing_icons.is_empty() {
            let _ = self.lp_cmd_tx.send(LpWorkerCmd::ExtractIcons(missing_icons));
        }

        // Compute Launchpad grid geometry symmetrically inside `pill`
        let lp_top_bar_h = if lp_customizing { 98.0 } else { 62.0 };
        let lp_bottom_h = 34.0;
        let lp_grid_x = pill.x + 36.0;
        let lp_grid_y = pill.y + lp_top_bar_h;
        let lp_grid_w = (pill.w - 72.0).max(200.0);
        let lp_grid_h = (pill.h - lp_top_bar_h - lp_bottom_h).max(160.0);
        let lp_cell_w = lp_grid_w / lp_cols as f32;
        let lp_cell_h = lp_grid_h / lp_rows as f32;
        self.launchpad_grid_w = lp_grid_w;

        let lp_hits = lp_active_hits;
        self.launchpad_hits = lp_hits.clone();
        let mut lp_ui_hits: Vec<(RectF, LaunchpadUiHit)> = Vec::new();
        let lp_search_w = (pill.w * 0.40).clamp(260.0, 360.0);
        let lp_search_rect = RectF::new(pill.cx() - lp_search_w * 0.5, pill.y + 15.0, lp_search_w, 32.0);
        let lp_search_clear_rect = RectF::new(lp_search_rect.right() - 25.0, lp_search_rect.cy() - 9.0, 18.0, 18.0);
        self.launchpad_search_rect = if self.launchpad_open {
            lp_search_rect
        } else {
            RectF::new(0.0, 0.0, 0.0, 0.0)
        };
        self.launchpad_search_clear_rect = if self.launchpad_open && !self.launchpad_query.is_empty() {
            lp_search_clear_rect
        } else {
            RectF::new(0.0, 0.0, 0.0, 0.0)
        };
        let lp_drag_state = self.launchpad_drag.clone();
        let lp_drag_icon_px = (lp_icon_sz * dpi).round().clamp(48.0, 96.0) as i32;
        let lp_drag_bmp = lp_drag_state.as_ref().and_then(|(path, _, _, _, moved)| {
            if *moved {
                gpu.get_cached_bitmap(&format!("launchpad:{path}@{lp_drag_icon_px}"))
            } else {
                None
            }
        });
        let calc_result = if self.launchpad_open { eval_calc(&self.launchpad_query) } else { None };
        let lp_selected = self.launchpad_selected;
        let lp_page = self.launchpad_page;
        let lp_total_pages = self.launchpad_total_pages;
        let lp_page_spring_val = self.launchpad_page_spring.value;
        let launchpad_open = self.launchpad_open;
        let launchpad_query = self.launchpad_query.clone();
        let satellite_rect = self.satellite_rect;
        let show_satellite = self.osd_banner.is_none();
        let launchpad_elapsed = self.launchpad_opened_at.elapsed().as_secs_f32();
        let osd_smooth_pct = self.osd_pct_spring.value.clamp(0.0, 100.0);
        let osd_pulse = self.osd_pulse_spring.value.clamp(0.0, 1.5);
        let show_island_shadow = cfg.island.show_shadow;

        // Pre-scaled cover tiers (2x for HiDPI): expanded art is 56px,
        // compact wing art is 22px. Cached per cover URL, so a track change
        // is the only invalidation; morph frames blit near-final size
        // instead of re-resampling the 160px source every frame.
        let sharp_cover = if !st.media.cover_url.is_empty() {
            gpu.get_cached_bitmap(&format!("cover:sharp:{}", st.media.cover_url))
                .and_then(|src| {
                    let (tier, px) = if is_expanded {
                        ("expanded_atoll", 176)
                    } else {
                        ("compact", 48)
                    };
                    gpu.get_or_create_prescaled(
                        &format!("cover:art:{}:{tier}", st.media.cover_url),
                        &src,
                        px,
                    )
                    .or(Some(src))
                })
        } else {
            None
        };
        let media_accent = if st.media.cover_accent != [0, 0, 0] {
            Color::rgb_u8(
                st.media.cover_accent[0],
                st.media.cover_accent[1],
                st.media.cover_accent[2],
                1.0,
            )
        } else {
            Color::rgb_u8(232, 100, 60, 1.0)
        };
        let has_battery = snap.stats.has_battery;
        let battery_pct = snap.stats.battery_pct;
        let battery_charging = snap.stats.battery_charging;
        let master_muted = snap.audio.muted;
        let minimized_items: Vec<(MinimizedWindowEntry, Option<_>)> =
            if is_expanded && !self.minimized_windows.is_empty() {
                self.minimized_windows
                    .iter()
                    .take(6)
                    .map(|e| (e.clone(), gpu.get_cached_bitmap(&e.icon_key)))
                    .collect()
            } else {
                Vec::new()
            };
        let has_minimized_windows = !self.minimized_windows.is_empty();
        let minimized_total = self.minimized_windows.len();
        let osd_icon_bmp = osd_opt
            .as_ref()
            .and_then(|o| (!o.icon_key.is_empty()).then(|| gpu.get_cached_bitmap(&o.icon_key)).flatten());
        let live_pos_sec = if st.media.active {
            if st.media.dur_sec > 1.0 {
                self.media_render_pos.clamp(0.0, st.media.dur_sec)
            } else {
                self.media_render_pos.max(0.0)
            }
        } else {
            st.media.pos_sec
        };

        let _ = self.win.render(gpu, |c: &mut GlassCanvas<'_>| {
            let moon = Color::rgb_u8(242, 232, 208, 1.0);

            if launchpad_open {
                let dark_t = Theme::DARK;
                let lp_white = Color::rgba(1.0, 1.0, 1.0, 0.94);
                let lp_muted = Color::rgba(1.0, 1.0, 1.0, 0.55);

                // macOS 26 (Tahoe) Liquid Glass Obsidian Launchpad shell
                let lp_dark_glass = Theme::DARK;
                c.draw_liquid_glass_26(
                    pill,
                    32.0,
                    &lp_dark_glass,
                    LiquidGlassStyle::Frosted,
                    Some(Color::rgb_u8(12, 14, 22, 1.0)),
                    1.08,
                );

                // Centered minimalist Apple search capsule
                let search = lp_search_rect;
                let search_hov = hover_pos.is_some_and(|(hx, hy)| search.contains(hx, hy));
                c.fill_rounded_rect(search, 16.0, Color::rgba(1.0, 1.0, 1.0, if search_hov || !launchpad_query.is_empty() { 0.11 } else { 0.08 }));
                c.stroke_rounded_rect(
                    search,
                    16.0,
                    Color::rgba(1.0, 1.0, 1.0, if !launchpad_query.is_empty() { 0.22 } else { 0.12 }),
                    0.9,
                );
                c.draw_phosphor_icon(
                    "magnifying-glass",
                    RectF::new(search.x + 11.0, search.cy() - 7.5, 15.0, 15.0),
                    lp_muted,
                    PhosphorWeight::Regular,
                );
                if launchpad_query.is_empty() {
                    c.draw_text(
                        "搜索",
                        RectF::new(search.x + 33.0, search.y, search.w - 46.0, search.h),
                        13.0,
                        TextWeight::Normal,
                        Color::rgba(1.0, 1.0, 1.0, 0.42),
                        TextAlign::Left,
                    );
                } else {
                    let right_reserve = if calc_result.is_some() { 104.0 } else { 32.0 };
                    c.draw_text(
                        &launchpad_query,
                        RectF::new(search.x + 33.0, search.y, (search.w - 33.0 - right_reserve).max(40.0), search.h),
                        13.5,
                        TextWeight::Medium,
                        Color::rgba(1.0, 1.0, 1.0, 0.96),
                        TextAlign::Left,
                    );
                    let est_w = launchpad_query.chars().fold(0.0_f32, |acc, ch| {
                        acc + if ch.is_ascii() { 7.6 } else { 13.6 }
                    });
                    let caret_x = (search.x + 35.0 + est_w).min(search.right() - right_reserve - 2.0);
                    c.fill_rounded_rect(
                        RectF::new(caret_x, search.cy() - 7.5, 1.8, 15.0),
                        0.9,
                        theme.accent,
                    );
                    let clr_r = lp_search_clear_rect;
                    let clr_hov = hover_pos.is_some_and(|(hx, hy)| clr_r.contains(hx, hy));
                    c.fill_circle(clr_r.cx(), clr_r.cy(), 8.5, Color::rgba(1.0, 1.0, 1.0, if clr_hov { 0.24 } else { 0.14 }));
                    c.draw_phosphor_icon("x", clr_r.inset(4.5, 4.5), lp_white, PhosphorWeight::Regular);
                }
                if let Some(value) = calc_result {
                    c.draw_text(
                        &format!("= {value}"),
                        RectF::new(search.right() - 106.0, search.y, 74.0, search.h),
                        13.0,
                        TextWeight::SemiBold,
                        theme.accent,
                        TextAlign::Right,
                    );
                }

                // Minimal top-right icon buttons (+ Add App, Customize, Settings)
                let settings_btn = RectF::new(pill.right() - 48.0, pill.y + 17.0, 28.0, 28.0);
                let s_hov = hover_pos.is_some_and(|(hx, hy)| settings_btn.contains(hx, hy));
                if s_hov {
                    c.fill_circle(settings_btn.cx(), settings_btn.cy(), 14.0, Color::rgba(1.0, 1.0, 1.0, 0.14));
                }
                c.draw_phosphor_icon("gear", settings_btn.inset(6.0, 6.0), if s_hov { lp_white } else { lp_muted }, PhosphorWeight::Regular);
                lp_ui_hits.push((settings_btn, LaunchpadUiHit::Action(AppAction::OpenSettings)));

                let right_slot_x = if lp_customizing {
                    let done_btn = RectF::new(settings_btn.x - 60.0, pill.y + 18.0, 52.0, 26.0);
                    let d_hov = hover_pos.is_some_and(|(hx, hy)| done_btn.contains(hx, hy));
                    draw_pill_button(c, done_btn, "完成", true, d_hov, &dark_t);
                    lp_ui_hits.push((done_btn, LaunchpadUiHit::ToggleCustomize));
                    done_btn.x
                } else {
                    let custom_btn = RectF::new(settings_btn.x - 36.0, pill.y + 17.0, 28.0, 28.0);
                    let c_hov = hover_pos.is_some_and(|(hx, hy)| custom_btn.contains(hx, hy));
                    if c_hov {
                        c.fill_circle(custom_btn.cx(), custom_btn.cy(), 14.0, Color::rgba(1.0, 1.0, 1.0, 0.14));
                    }
                    c.draw_phosphor_icon("grid-four", custom_btn.inset(6.0, 6.0), if c_hov { lp_white } else { lp_muted }, PhosphorWeight::Regular);
                    lp_ui_hits.push((custom_btn, LaunchpadUiHit::ToggleCustomize));
                    custom_btn.x
                };

                let add_app_btn = RectF::new(right_slot_x - 36.0, pill.y + 17.0, 28.0, 28.0);
                let a_hov = hover_pos.is_some_and(|(hx, hy)| add_app_btn.contains(hx, hy));
                if lp_picker_open || a_hov {
                    c.fill_circle(
                        add_app_btn.cx(),
                        add_app_btn.cy(),
                        14.0,
                        if lp_picker_open {
                            theme.accent.with_alpha(0.85)
                        } else {
                            Color::rgba(1.0, 1.0, 1.0, 0.14)
                        },
                    );
                }
                c.draw_text(
                    "+",
                    RectF::new(add_app_btn.x, add_app_btn.y - 1.0, add_app_btn.w, add_app_btn.h),
                    19.0,
                    TextWeight::Medium,
                    if lp_picker_open || a_hov { lp_white } else { lp_muted },
                    TextAlign::Center,
                );
                lp_ui_hits.push((add_app_btn, LaunchpadUiHit::TogglePicker));

                // Built-in Liquid Glass App Picker Overlay (great for non-Dock users!)
                if lp_picker_open {
                    let panel = RectF::new(pill.x + 36.0, pill.y + 58.0, pill.w - 72.0, pill.h - 82.0);
                    c.fill_rounded_rect(panel, 20.0, Color::rgba(1.0, 1.0, 1.0, 0.055));
                    c.stroke_rounded_rect(panel, 20.0, Color::rgba(1.0, 1.0, 1.0, 0.12), 0.9);

                    c.draw_text(
                        &format!("从已安装应用添加（{lp_picker_total}）"),
                        RectF::new(panel.x + 18.0, panel.y + 12.0, 240.0, 26.0),
                        13.5,
                        TextWeight::SemiBold,
                        lp_white,
                        TextAlign::Left,
                    );
                    let done_pick = RectF::new(panel.right() - 72.0, panel.y + 12.0, 56.0, 26.0);
                    let browse_btn = RectF::new(done_pick.x - 118.0, panel.y + 12.0, 110.0, 26.0);
                    draw_pill_button(
                        c,
                        browse_btn,
                        "浏览本地文件…",
                        false,
                        hover_pos.is_some_and(|(hx, hy)| browse_btn.contains(hx, hy)),
                        &dark_t,
                    );
                    draw_pill_button(
                        c,
                        done_pick,
                        "完成",
                        true,
                        hover_pos.is_some_and(|(hx, hy)| done_pick.contains(hx, hy)),
                        &dark_t,
                    );
                    lp_ui_hits.push((browse_btn, LaunchpadUiHit::Action(AppAction::LaunchpadPickAddFiles)));
                    lp_ui_hits.push((done_pick, LaunchpadUiHit::TogglePicker));

                    let list_x = panel.x + 16.0;
                    let list_y = panel.y + 48.0;
                    let list_w = panel.w - 32.0;
                    let col_gap = 12.0;
                    let col_w = (list_w - col_gap) * 0.5;
                    let row_h = ((panel.h - 92.0) / 5.0).clamp(42.0, 58.0);

                    if lp_picker_items.is_empty() {
                        c.draw_text(
                            if self.launchpad_catalog.is_empty() {
                                "正在扫描已安装应用…"
                            } else {
                                "未找到匹配的应用，试试其他关键词或点击「浏览本地文件…」"
                            },
                            RectF::new(list_x, list_y + 40.0, list_w, 40.0),
                            12.5,
                            TextWeight::Medium,
                            lp_muted,
                            TextAlign::Center,
                        );
                    } else {
                        for (idx, (name, path, added, bmp)) in lp_picker_items.iter().enumerate() {
                            let col = idx % 2;
                            let row = idx / 2;
                            let card = RectF::new(
                                list_x + col as f32 * (col_w + col_gap),
                                list_y + row as f32 * (row_h + 6.0),
                                col_w,
                                row_h - 2.0,
                            );
                            let c_hov = hover_pos.is_some_and(|(hx, hy)| card.contains(hx, hy));
                            c.fill_rounded_rect(
                                card,
                                12.0,
                                Color::rgba(1.0, 1.0, 1.0, if c_hov { 0.11 } else { 0.06 }),
                            );
                            let icon_sz = (card.h - 14.0).clamp(24.0, 34.0);
                            let icon_r = RectF::new(card.x + 10.0, card.cy() - icon_sz * 0.5, icon_sz, icon_sz);
                            if let Some(icon) = bmp {
                                c.draw_bitmap(icon, icon_r, 0.96);
                            } else {
                                c.fill_rounded_rect(icon_r, 8.0, Color::rgba(1.0, 1.0, 1.0, 0.12));
                                if let Some(ch) = name.chars().next() {
                                    c.draw_text(
                                        &ch.to_uppercase().to_string(),
                                        icon_r,
                                        14.0,
                                        TextWeight::SemiBold,
                                        lp_white,
                                        TextAlign::Center,
                                    );
                                }
                            }
                            let act_btn = RectF::new(card.right() - 68.0, card.cy() - 12.0, 58.0, 24.0);
                            c.draw_text_ex(
                                name,
                                RectF::new(icon_r.right() + 10.0, card.y, (act_btn.x - icon_r.right() - 16.0).max(40.0), card.h),
                                12.0,
                                TextWeight::Medium,
                                lp_white,
                                TextAlign::Left,
                                false,
                                true,
                            );
                            if *added {
                                c.fill_rounded_rect(act_btn, 12.0, Color::rgb_u8(48, 209, 88, 0.20));
                                c.draw_text("已添加", act_btn, 10.5, TextWeight::SemiBold, Color::rgb_u8(78, 224, 114, 1.0), TextAlign::Center);
                            } else {
                                let b_hov = hover_pos.is_some_and(|(hx, hy)| act_btn.contains(hx, hy));
                                draw_pill_button(c, act_btn, "+ 添加", b_hov, b_hov, &dark_t);
                                lp_ui_hits.push((
                                    act_btn.inset(-2.0, -2.0),
                                    LaunchpadUiHit::Action(AppAction::LaunchpadAddCatalogApp {
                                        name: name.clone(),
                                        path: path.clone(),
                                    }),
                                ));
                            }
                        }
                    }

                    c.draw_text(
                        "提示：滚轮查看更多应用，也可直接把桌面图标或 .exe 拖进启动台",
                        RectF::new(panel.x + 16.0, panel.bottom() - 28.0, panel.w - 32.0, 20.0),
                        10.8,
                        TextWeight::Normal,
                        Color::rgba(1.0, 1.0, 1.0, 0.44),
                        TextAlign::Center,
                    );
                    return;
                }

                // Compact customization strip when editing
                if lp_customizing {
                    let bar = RectF::new(pill.x + 36.0, pill.y + 56.0, pill.w - 72.0, 32.0);
                    c.fill_rounded_rect(bar, 12.0, Color::rgba(1.0, 1.0, 1.0, 0.06));
                    c.stroke_rounded_rect(bar, 12.0, Color::rgba(1.0, 1.0, 1.0, 0.09), 0.8);

                    let mut bx = bar.x + 8.0;
                    let by = bar.y + 4.0;
                    let bh = 24.0;

                    for (lbl, cols_v, rows_v) in [("7×5", 7u8, 5u8), ("6×4", 6, 4), ("5×3", 5, 3), ("8×4", 8, 4)] {
                        let r = RectF::new(bx, by, 42.0, bh);
                        let active = lp_cols == cols_v as usize && lp_rows == rows_v as usize;
                        draw_pill_button(c, r, lbl, active, hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)), &dark_t);
                        lp_ui_hits.push((r, LaunchpadUiHit::Action(AppAction::LaunchpadSetGrid { cols: cols_v, rows: rows_v })));
                        bx += 46.0;
                    }
                    bx += 6.0;
                    for (lbl, sz_v) in [("小", 42.0_f32), ("中", 50.0), ("大", 58.0)] {
                        let r = RectF::new(bx, by, 32.0, bh);
                        let active = (lp_icon_sz - sz_v).abs() < 3.0;
                        draw_pill_button(c, r, lbl, active, hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)), &dark_t);
                        lp_ui_hits.push((r, LaunchpadUiHit::Action(AppAction::LaunchpadSetIconSize(sz_v))));
                        bx += 36.0;
                    }
                    bx += 6.0;
                    let name_r = RectF::new(bx, by, 48.0, bh);
                    draw_pill_button(c, name_r, "名称", !lp_hide_names, hover_pos.is_some_and(|(hx, hy)| name_r.contains(hx, hy)), &dark_t);
                    lp_ui_hits.push((name_r, LaunchpadUiHit::Action(AppAction::LaunchpadToggleHideNames)));
                    bx += 54.0;

                    let add_r = RectF::new(bx, by, 36.0, bh);
                    draw_pill_button(c, add_r, "+", false, hover_pos.is_some_and(|(hx, hy)| add_r.contains(hx, hy)), &dark_t);
                    lp_ui_hits.push((add_r, LaunchpadUiHit::TogglePicker));
                    bx += 42.0;

                    if lp_has_mdf && lp_has_dock_order {
                        let sync_r = RectF::new(bx, by, 80.0, bh);
                        draw_pill_button(c, sync_r, "同步 Dock", !lp_using_custom_order, hover_pos.is_some_and(|(hx, hy)| sync_r.contains(hx, hy)), &dark_t);
                        lp_ui_hits.push((sync_r, LaunchpadUiHit::Action(AppAction::LaunchpadSyncDockOrder)));
                        bx += 86.0;
                    } else {
                        let (src_lbl, next_mode) = match lp_source_mode.as_str() {
                            "all" => ("来源: 全部", "custom"),
                            "custom" => ("来源: 自选", "desktop"),
                            _ => ("来源: 桌面", "all"),
                        };
                        let src_r = RectF::new(bx, by, 82.0, bh);
                        draw_pill_button(c, src_r, src_lbl, false, hover_pos.is_some_and(|(hx, hy)| src_r.contains(hx, hy)), &dark_t);
                        lp_ui_hits.push((src_r, LaunchpadUiHit::Action(AppAction::LaunchpadSetSourceMode(next_mode.into()))));
                        bx += 88.0;
                        if lp_using_custom_order && bx + 72.0 <= bar.right() {
                            let rst_r = RectF::new(bx, by, 68.0, bh);
                            draw_pill_button(c, rst_r, "重置排序", false, hover_pos.is_some_and(|(hx, hy)| rst_r.contains(hx, hy)), &dark_t);
                            lp_ui_hits.push((rst_r, LaunchpadUiHit::Action(AppAction::LaunchpadResetOrder)));
                            bx += 74.0;
                        }
                    }

                    if lp_hidden_count > 0 && bx + 68.0 <= bar.right() {
                        let rest_r = RectF::new(bx, by, 68.0, bh);
                        draw_pill_button(c, rest_r, &format!("恢复({lp_hidden_count})"), false, hover_pos.is_some_and(|(hx, hy)| rest_r.contains(hx, hy)), &dark_t);
                        lp_ui_hits.push((rest_r, LaunchpadUiHit::Action(AppAction::LaunchpadRestoreHidden)));
                    }
                }

                // Clipped true dual-page sliding viewport for macOS-smooth pagination
                let page_stride = lp_grid_w + 48.0;
                let dragged_path = lp_drag_state
                    .as_ref()
                    .and_then(|(p, _, _, _, moved)| moved.then_some(p.as_str()));
                let clip_rect = RectF::new(pill.x + 20.0, lp_grid_y - 6.0, (pill.w - 40.0).max(160.0), lp_grid_h + 12.0);
                c.push_clip(clip_rect);
                for (page_idx, page_items) in &lp_pages {
                    let delta_p = *page_idx as f32 - lp_page_spring_val;
                    let page_offset_x = delta_p * page_stride;
                    let page_fade = (1.0 - delta_p.abs() * 0.35).clamp(0.0, 1.0);
                    for (i, (name, path, pinned, hidden, bmp)) in page_items.iter().enumerate() {
                        let col = i % lp_cols;
                        let row = i / lp_cols;
                        let base_tile = RectF::new(
                            lp_grid_x + col as f32 * lp_cell_w,
                            lp_grid_y + row as f32 * lp_cell_h,
                            lp_cell_w,
                            lp_cell_h,
                        )
                        .inset(4.0, 2.0);
                        let tile = RectF::new(base_tile.x + page_offset_x, base_tile.y, base_tile.w, base_tile.h);
                        let alpha = ((launchpad_elapsed - col as f32 * 0.010) / 0.12).clamp(0.0, 1.0) * page_fade;
                        let is_drag_src = dragged_path.is_some_and(|dp| dp.eq_ignore_ascii_case(path));
                        let hov = *page_idx == lp_page && delta_p.abs() < 0.08 && hover_pos.is_some_and(|(hx, hy)| base_tile.contains(hx, hy));
                        let item_alpha = if is_drag_src {
                            0.28 * alpha
                        } else if *hidden {
                            0.38 * alpha
                        } else {
                            alpha
                        };

                        if is_drag_src {
                            c.stroke_rounded_rect(tile.inset(4.0, 2.0), 18.0, theme.accent.with_alpha(0.45), 1.2);
                        } else if dragged_path.is_some() && hov {
                            c.fill_rounded_rect(tile.inset(2.0, 1.0), 18.0, theme.accent.with_alpha(0.20));
                            c.stroke_rounded_rect(tile.inset(2.0, 1.0), 18.0, theme.accent.with_alpha(0.85), 1.4);
                        } else if hov {
                            c.fill_rounded_rect(tile.inset(2.0, 1.0), 18.0, Color::rgba(1.0, 1.0, 1.0, 0.08 * alpha));
                        } else if i == lp_selected && !launchpad_query.is_empty() {
                            c.fill_rounded_rect(tile.inset(2.0, 1.0), 18.0, Color::rgba(1.0, 1.0, 1.0, 0.10 * alpha));
                        }

                        let eff_icon = (lp_icon_sz + if hov && !lp_customizing { 4.0 } else { 0.0 })
                            .min(tile.w - 14.0)
                            .min(if lp_hide_names { tile.h - 10.0 } else { tile.h - 26.0 })
                            .max(28.0);
                        let icon_y = if lp_hide_names {
                            tile.cy() - eff_icon * 0.5
                        } else {
                            tile.y + ((tile.h - 22.0 - eff_icon) * 0.5).max(4.0)
                        };
                        let icon_r = RectF::new(tile.cx() - eff_icon * 0.5, icon_y, eff_icon, eff_icon);
                        let jiggle_deg = if lp_customizing && !is_drag_src {
                            (launchpad_elapsed * 14.5 + i as f32 * 0.9).sin() * 2.1
                        } else {
                            0.0
                        };

                        if let Some(icon) = bmp {
                            c.draw_bitmap_rotated(icon, icon_r, item_alpha, jiggle_deg);
                        } else {
                            c.fill_rounded_rect(icon_r, 14.0, Color::rgba(1.0, 1.0, 1.0, 0.10 * item_alpha));
                            c.stroke_rounded_rect(icon_r, 14.0, Color::rgba(1.0, 1.0, 1.0, 0.12 * item_alpha), 0.8);
                            if let Some(ch) = name.chars().next() {
                                let initial = ch.to_uppercase().to_string();
                                c.draw_text(&initial, icon_r, (eff_icon * 0.38).max(14.0), TextWeight::SemiBold, Color::rgba(1.0, 1.0, 1.0, 0.88 * item_alpha), TextAlign::Center);
                            }
                        }

                        if *pinned && !lp_customizing {
                            c.fill_circle(icon_r.right() - 2.0, icon_r.y + 2.0, 3.0, theme.accent.with_alpha(alpha));
                        }

                        if lp_customizing && *page_idx == lp_page {
                            let del_r = RectF::new(icon_r.x - 5.0, icon_r.y - 5.0, 18.0, 18.0);
                            let del_hov = hover_pos.is_some_and(|(hx, hy)| del_r.contains(hx, hy));
                            let badge_col = if *hidden {
                                Color::rgb_u8(52, 199, 89, if del_hov { 1.0 } else { 0.9 })
                            } else {
                                Color::rgb_u8(255, 69, 58, if del_hov { 1.0 } else { 0.9 })
                            };
                            c.fill_circle(del_r.cx(), del_r.cy(), 8.5, badge_col);
                            c.draw_text(
                                if *hidden { "+" } else { "×" },
                                del_r,
                                11.5,
                                TextWeight::Bold,
                                Color::rgba(1.0, 1.0, 1.0, 0.98),
                                TextAlign::Center,
                            );
                            lp_ui_hits.push((del_r.inset(-2.0, -2.0), LaunchpadUiHit::RemoveApp(path.clone())));
                        }

                        if !lp_hide_names {
                            c.draw_text_ex(
                                name,
                                RectF::new(tile.x + 2.0, icon_r.bottom() + 4.0, tile.w - 4.0, 18.0),
                                11.0,
                                TextWeight::Normal,
                                Color::rgba(1.0, 1.0, 1.0, (if hov { 1.0 } else { 0.88 }) * item_alpha),
                                TextAlign::Center,
                                false,
                                true,
                            );
                        }
                    }

                    // End-of-grid "+ 添加应用" tile on the last page when not searching
                    if launchpad_query.is_empty() && *page_idx + 1 == lp_total_pages && page_items.len() < page_size {
                        let idx = page_items.len();
                        let col = idx % lp_cols;
                        let row = idx / lp_cols;
                        let base_tile = RectF::new(
                            lp_grid_x + col as f32 * lp_cell_w,
                            lp_grid_y + row as f32 * lp_cell_h,
                            lp_cell_w,
                            lp_cell_h,
                        )
                        .inset(4.0, 2.0);
                        let tile = RectF::new(base_tile.x + page_offset_x, base_tile.y, base_tile.w, base_tile.h);
                        let hov = *page_idx == lp_page && delta_p.abs() < 0.08 && hover_pos.is_some_and(|(hx, hy)| base_tile.contains(hx, hy));
                        let eff_icon = lp_icon_sz
                            .min(tile.w - 14.0)
                            .min(if lp_hide_names { tile.h - 10.0 } else { tile.h - 26.0 })
                            .max(30.0);
                        let icon_y = if lp_hide_names {
                            tile.cy() - eff_icon * 0.5
                        } else {
                            tile.y + ((tile.h - 22.0 - eff_icon) * 0.5).max(4.0)
                        };
                        let icon_r = RectF::new(tile.cx() - eff_icon * 0.5, icon_y, eff_icon, eff_icon);
                        c.fill_rounded_rect(icon_r, 14.0, Color::rgba(1.0, 1.0, 1.0, if hov { 0.14 } else { 0.06 }));
                        c.stroke_rounded_rect(icon_r, 14.0, Color::rgba(1.0, 1.0, 1.0, if hov { 0.34 } else { 0.16 }), 1.0);
                        c.draw_text("+", RectF::new(icon_r.x, icon_r.y - 2.0, icon_r.w, icon_r.h), (eff_icon * 0.48).max(18.0), TextWeight::Medium, Color::rgba(1.0, 1.0, 1.0, if hov { 0.96 } else { 0.68 }), TextAlign::Center);
                        if !lp_hide_names {
                            c.draw_text_ex(
                                "添加应用",
                                RectF::new(tile.x + 2.0, icon_r.bottom() + 4.0, tile.w - 4.0, 18.0),
                                11.0,
                                TextWeight::Normal,
                                Color::rgba(1.0, 1.0, 1.0, if hov { 0.95 } else { 0.60 }),
                                TextAlign::Center,
                                false,
                                true,
                            );
                        }
                        if *page_idx == lp_page {
                            lp_ui_hits.push((base_tile, LaunchpadUiHit::TogglePicker));
                        }
                    }
                }
                c.pop_clip();

                // Clean centered empty state when there are zero apps in the Launchpad
                if launchpad_query.is_empty() && lp_pages.iter().all(|(_, items)| items.is_empty()) {
                    let card = RectF::new(pill.cx() - 150.0, lp_grid_y + (lp_grid_h - 132.0) * 0.5, 300.0, 132.0);
                    c.fill_rounded_rect(card, 20.0, Color::rgba(1.0, 1.0, 1.0, 0.06));
                    c.stroke_rounded_rect(card, 20.0, Color::rgba(1.0, 1.0, 1.0, 0.14), 0.9);
                    c.draw_text("启动台还是空的", RectF::new(card.x, card.y + 20.0, card.w, 24.0), 14.5, TextWeight::SemiBold, lp_white, TextAlign::Center);
                    c.draw_text("点击下方按钮挑选应用，或直接拖入快捷方式", RectF::new(card.x + 16.0, card.y + 46.0, card.w - 32.0, 22.0), 11.2, TextWeight::Normal, lp_muted, TextAlign::Center);
                    let empty_add = RectF::new(card.cx() - 72.0, card.bottom() - 48.0, 144.0, 30.0);
                    draw_pill_button(c, empty_add, "+ 添加应用", true, hover_pos.is_some_and(|(hx, hy)| empty_add.contains(hx, hy)), &dark_t);
                    lp_ui_hits.push((empty_add, LaunchpadUiHit::TogglePicker));
                }

                // Bottom pagination bar: centered macOS page dots only (no instructional hint text)
                let foot_cy = pill.bottom() - 18.0;
                if lp_total_pages > 1 {
                    let dot_gap = 14.0;
                    let dots_w = (lp_total_pages as f32 - 1.0) * dot_gap;
                    let start_x = pill.cx() - dots_w * 0.5;
                    for p in 0..lp_total_pages {
                        let dx = start_x + p as f32 * dot_gap;
                        let active = p == lp_page;
                        c.fill_circle(
                            dx,
                            foot_cy,
                            if active { 3.8 } else { 2.8 },
                            if active { Color::rgba(1.0, 1.0, 1.0, 0.96) } else { Color::rgba(1.0, 1.0, 1.0, 0.26) },
                        );
                        lp_ui_hits.push((
                            RectF::new(dx - 7.0, foot_cy - 10.0, 14.0, 20.0),
                            LaunchpadUiHit::PageSelect(p),
                        ));
                    }
                    let prev_r = RectF::new(start_x - 38.0, foot_cy - 12.0, 24.0, 24.0);
                    let next_r = RectF::new(start_x + dots_w + 14.0, foot_cy - 12.0, 24.0, 24.0);
                    if lp_page > 0 {
                        let hov = hover_pos.is_some_and(|(hx, hy)| prev_r.contains(hx, hy));
                        if hov {
                            c.fill_circle(prev_r.cx(), prev_r.cy(), 11.0, Color::rgba(1.0, 1.0, 1.0, 0.12));
                        }
                        c.draw_text("‹", prev_r, 16.0, TextWeight::Bold, lp_white, TextAlign::Center);
                        lp_ui_hits.push((prev_r, LaunchpadUiHit::PagePrev));
                    }
                    if lp_page + 1 < lp_total_pages {
                        let hov = hover_pos.is_some_and(|(hx, hy)| next_r.contains(hx, hy));
                        if hov {
                            c.fill_circle(next_r.cx(), next_r.cy(), 11.0, Color::rgba(1.0, 1.0, 1.0, 0.12));
                        }
                        c.draw_text("›", next_r, 16.0, TextWeight::Bold, lp_white, TextAlign::Center);
                        lp_ui_hits.push((next_r, LaunchpadUiHit::PageNext));
                    }
                }

                // Floating ghost icon while dragging to reorder
                if let Some((_, ref name, _, (cx, cy), true)) = lp_drag_state {
                    let sz = lp_icon_sz + 8.0;
                    let ghost = RectF::new(cx - sz * 0.5, cy - sz * 0.5, sz, sz);
                    c.fill_rounded_rect(ghost.inset(-8.0, -8.0), 18.0, Color::rgba(1.0, 1.0, 1.0, 0.12));
                    if let Some(ref bmp) = lp_drag_bmp {
                        c.draw_bitmap(bmp, ghost, 0.92);
                    }
                    c.draw_text(name, RectF::new(cx - 48.0, ghost.bottom() + 4.0, 96.0, 16.0), 10.5, TextWeight::SemiBold, lp_white, TextAlign::Center);
                }
                return;
            }
            // Smooth closing morph shell when Launchpad is shrinking back into the compact island
            if lp_visual_active {
                let r = (ph * 0.5).min(32.0);
                c.fill_gradient_rounded_rect(
                    pill,
                    r,
                    Color::rgb_u8(14, 14, 17, 0.96),
                    Color::rgb_u8(8, 8, 10, 0.98),
                );
                c.stroke_rounded_rect(pill.inset(0.5, 0.5), r, Color::rgba(1.0, 1.0, 1.0, 0.12), 1.0);
                return;
            }

            // Morphing progress: compact capsule (0.0) -> expanded island (1.0)
            let morph_t = ((ph - 32.0) / 160.0).clamp(0.0, 1.0);
            let pure_black = Color::rgba(0.0, 0.0, 0.0, 1.0);
            let pill_rim = Color::rgba(1.0, 1.0, 1.0, 0.11 + 0.09 * hover_t);
            if show_island_shadow {
                if let Some(wg) = left_wing_geom {
                    if wg.shadow_alpha > 0.01 {
                        c.fill_rounded_rect(
                            RectF::new(
                                left_wing_rect.x - 2.0,
                                left_wing_rect.y + 4.0,
                                left_wing_rect.w + 4.0,
                                left_wing_rect.h + 2.0,
                            ),
                            wg.wing_r + 2.0,
                            Color::rgba(0.0, 0.0, 0.0, 0.44 * wg.shadow_alpha),
                        );
                    }
                }
            }
            if is_notch_mode {
                let top_r = 7.0 + 12.0 * morph_t;
                let bot_r = 14.0 + 10.0 * morph_t;
                if show_island_shadow {
                    c.fill_notch_shape(
                        RectF::new(pill.x - 2.0, pill.y + 4.0, pill.w + 4.0, pill.h + 2.0),
                        top_r,
                        bot_r + 2.0,
                        Color::rgba(0.0, 0.0, 0.0, 0.44),
                    );
                }
                c.fill_notch_shape(pill, top_r, bot_r, pure_black);
            } else {
                let radius = (ph * 0.5) * (1.0 - morph_t) + 24.0 * morph_t;
                if show_island_shadow {
                    c.fill_rounded_rect(
                        RectF::new(pill.x - 2.0, pill.y + 4.0, pill.w + 4.0, pill.h + 2.0),
                        radius + 2.0,
                        Color::rgba(0.0, 0.0, 0.0, 0.44),
                    );
                }
                c.fill_rounded_rect(pill, radius, pure_black);
                c.stroke_rounded_rect(pill.inset(0.5, 0.5), radius, pill_rim, 1.0);
            }

            if let Some(wg) = left_wing_geom {
                let l_hov = hover_pos.is_some_and(|(hx, hy)| left_wing_rect.contains(hx, hy));
                if wg.neck_tension > 0.001 {
                    c.fill_metaball_bridge(
                        wg.wing_cap_x,
                        wg.wing_r,
                        wg.pill_cap_x,
                        wg.pill_r,
                        pill.cy(),
                        wg.neck_tension,
                        pure_black,
                    );
                }
                c.fill_rounded_rect(left_wing_rect, wg.wing_r, pure_black);
                if !is_notch_mode && wg.rim_alpha > 0.01 {
                    c.stroke_rounded_rect(
                        left_wing_rect.inset(0.5, 0.5),
                        wg.wing_r,
                        Color::rgba(1.0, 1.0, 1.0, (if l_hov { 0.28 } else { 0.12 }) * wg.rim_alpha),
                        1.0,
                    );
                }
            }

            if let Some(activity) = secondary.as_ref() {
                let progress = self.bubble_spring.value.clamp(0.0, 1.25);
                if progress < 0.78 {
                    let neck_t = (1.0 - progress / 0.78).clamp(0.0, 1.0);
                    let neck_half = (bubble_d * 0.40 * neck_t.powf(1.35)).max(0.0);
                    if neck_half > 0.35 {
                        c.fill_liquid_neck(pill.right() - 4.0, self.bubble_rect.cx(), self.bubble_rect.cy(), neck_half, pure_black);
                    }
                }
                let br = bubble_d * 0.5 * progress.clamp(0.0, 1.08);
                let b_hov = hover_pos.is_some_and(|(hx, hy)| self.bubble_rect.contains(hx, hy));
                c.fill_circle(self.bubble_rect.cx(), self.bubble_rect.cy(), br, pure_black);
                if !is_notch_mode && progress > 0.3 {
                    c.stroke_circle(
                        self.bubble_rect.cx(),
                        self.bubble_rect.cy(),
                        (br - 0.5).max(1.0),
                        Color::rgba(1.0, 1.0, 1.0, if b_hov { 0.28 } else { 0.12 }),
                        1.0,
                    );
                }
                if progress > 0.55 {
                    if activity.kind == ActivityKind::Media && !st.media.cover_url.is_empty() {
                        if let Some(ref bmp) = sharp_cover {
                            let art_r = br * 0.66;
                            let art = RectF::new(
                                self.bubble_rect.cx() - art_r,
                                self.bubble_rect.cy() - art_r,
                                art_r * 2.0,
                                art_r * 2.0,
                            );
                            c.fill_rounded_bitmap_cover(art, art_r, bmp);
                            c.stroke_circle(self.bubble_rect.cx(), self.bubble_rect.cy(), art_r + 0.5, media_accent, 1.4);
                        } else {
                            c.draw_island_tab_icon("media", self.bubble_rect, media_accent);
                        }
                    } else if activity.kind == ActivityKind::Media {
                        c.draw_island_tab_icon("media", self.bubble_rect, media_accent);
                    } else if activity.kind == ActivityKind::Timer {
                        let remain = if timer_total_sec > 0 {
                            timer_remaining_sec as f32 / timer_total_sec as f32
                        } else {
                            0.0
                        };
                        let sweep = (1.0 - remain) * std::f32::consts::TAU;
                        let ring_box = RectF::new(
                            self.bubble_rect.cx() - br * 0.66,
                            self.bubble_rect.cy() - br * 0.66,
                            br * 1.32,
                            br * 1.32,
                        );
                        c.draw_apple_timer_ring(ring_box, remain, timer_running, sweep);
                    } else {
                        c.draw_island_tab_icon(&activity.tab, self.bubble_rect, Color::rgba(1.0, 1.0, 1.0, 0.92));
                    }
                }
            }

            let white = Color::rgba(0.98, 0.98, 1.0, 0.96);
            let muted = Color::rgba(0.86, 0.88, 0.94, 0.68);

            if let Some(offer) = self.lan_offer.as_ref() {
                c.fill_rounded_rect(pill, 28.0, Color::rgb_u8(18, 22, 31, 0.98));
                c.stroke_rounded_rect(pill.inset(0.5, 0.5), 28.0, Color::rgba(1.0, 1.0, 1.0, 0.12), 1.0);
                c.fill_circle(pill.x + 46.0, pill.y + 48.0, 23.0, Color::rgb_u8(38, 105, 190, 1.0));
                c.draw_phosphor_icon("arrow-down", RectF::new(pill.x + 31.0, pill.y + 33.0, 30.0, 30.0), white, PhosphorWeight::Regular);
                c.draw_text(&format!("{} 想发送文件", offer.sender), RectF::new(pill.x + 84.0, pill.y + 22.0, pill.w - 112.0, 26.0), 16.0, TextWeight::SemiBold, white, TextAlign::Left);
                c.draw_text(&format!("{} · {}", offer.file_name, format_bytes(offer.file_size)), RectF::new(pill.x + 84.0, pill.y + 53.0, pill.w - 112.0, 44.0), 13.0, TextWeight::Normal, muted, TextAlign::Left);
                let reject = RectF::new(pill.x + 84.0, pill.bottom() - 52.0, 112.0, 34.0);
                let accept = RectF::new(reject.right() + 10.0, reject.y, 126.0, 34.0);
                draw_pill_button(c, reject, "拒绝", false, hover_pos.is_some_and(|(hx, hy)| reject.contains(hx, hy)), &Theme::DARK);
                draw_pill_button(c, accept, "接受", true, hover_pos.is_some_and(|(hx, hy)| accept.contains(hx, hy)), &Theme::DARK);
                hits.push(Hit { rect: reject, action: AppAction::IslandLanReject(offer.id) });
                hits.push(Hit { rect: accept, action: AppAction::IslandLanAccept(offer.id) });
                return;
            }

            if !is_expanded {
                let clip_pad_x = if is_notch_mode { 7.5 } else { 2.0 };
                let pill_clip = RectF::new(
                    pill.x + clip_pad_x,
                    pill.y,
                    (pill.w - clip_pad_x * 2.0).max(0.0),
                    pill.h,
                );
                if let Some((done, total, _)) = self.lan_progress {
                    c.fill_rounded_rect(pill, pill.h * 0.5, Color::rgb_u8(10, 12, 17, 1.0));
                    c.fill_circle(pill.x + 23.0, pill.cy(), 11.0, Color::rgb_u8(45, 145, 255, 1.0));
                    c.draw_phosphor_icon("arrow-down", RectF::new(pill.x + 15.0, pill.cy() - 8.0, 16.0, 16.0), white, PhosphorWeight::Regular);
                    let pct = if total == 0 { 0 } else { (done.saturating_mul(100) / total).min(100) };
                    c.draw_text(&format!("{pct}%"), RectF::new(pill.x + 48.0, pill.y, 72.0, pill.h), 17.0, TextWeight::SemiBold, white, TextAlign::Left);
                    c.draw_arc_ring(pill.right() - 23.0, pill.cy(), 11.0, 2.5, pct as f32 / 100.0, Color::rgba(1.0, 1.0, 1.0, 0.15), Color::rgb_u8(45, 145, 255, 1.0));
                } else if let Some((path_opt, _)) = &self.lan_completed {
                    c.fill_rounded_rect(pill, pill.h * 0.5, Color::rgb_u8(10, 12, 17, 1.0));
                    if let Some(path) = path_opt {
                        c.draw_text("已收到文件", RectF::new(pill.x + 16.0, pill.y, 118.0, pill.h), 13.5, TextWeight::SemiBold, white, TextAlign::Left);
                        let open = RectF::new(pill.right() - 140.0, pill.y + 6.0, 98.0, pill.h - 12.0);
                        let dismiss = RectF::new(pill.right() - 34.0, pill.cy() - 12.0, 24.0, 24.0);
                        draw_pill_button(c, open, "打开文件夹", true, hover_pos.is_some_and(|(hx, hy)| open.contains(hx, hy)), &Theme::DARK);
                        let d_col = if hover_pos.is_some_and(|(hx, hy)| dismiss.contains(hx, hy)) { Color::rgb_u8(64, 67, 75, 1.0) } else { Color::rgb_u8(42, 44, 49, 1.0) };
                        c.fill_circle(dismiss.cx(), dismiss.cy(), 12.0, d_col);
                        c.draw_phosphor_icon("x", dismiss.inset(4.0, 4.0), moon, PhosphorWeight::Regular);
                        hits.push(Hit { rect: open, action: AppAction::IslandOpenFolder(path.parent().unwrap_or(path).to_string_lossy().into_owned()) });
                        hits.push(Hit { rect: dismiss, action: AppAction::IslandLanDismiss });
                    } else {
                        c.draw_phosphor_icon("check", RectF::new(pill.x + 14.0, pill.cy() - 10.0, 20.0, 20.0), Color::rgb_u8(93, 230, 145, 1.0), PhosphorWeight::Regular);
                        c.draw_text("文件已发送", RectF::new(pill.x + 42.0, pill.y, pill.w - 84.0, pill.h), 13.5, TextWeight::SemiBold, white, TextAlign::Left);
                        let dismiss = RectF::new(pill.right() - 34.0, pill.cy() - 12.0, 24.0, 24.0);
                        let d_col = if hover_pos.is_some_and(|(hx, hy)| dismiss.contains(hx, hy)) { Color::rgb_u8(64, 67, 75, 1.0) } else { Color::rgb_u8(42, 44, 49, 1.0) };
                        c.fill_circle(dismiss.cx(), dismiss.cy(), 12.0, d_col);
                        c.draw_phosphor_icon("x", dismiss.inset(4.0, 4.0), moon, PhosphorWeight::Regular);
                        hits.push(Hit { rect: dismiss, action: AppAction::IslandLanDismiss });
                    }
                } else if self.lan_failed_until.is_some() {
                    c.fill_rounded_rect(pill, pill.h * 0.5, Color::rgb_u8(10, 12, 17, 1.0));
                    c.draw_text("传输失败", RectF::new(pill.x + 16.0, pill.y, pill.w - 58.0, pill.h), 13.0, TextWeight::Medium, theme.danger, TextAlign::Center);
                    let dismiss = RectF::new(pill.right() - 34.0, pill.cy() - 12.0, 24.0, 24.0);
                    let d_col = if hover_pos.is_some_and(|(hx, hy)| dismiss.contains(hx, hy)) { Color::rgb_u8(64, 67, 75, 1.0) } else { Color::rgb_u8(42, 44, 49, 1.0) };
                    c.fill_circle(dismiss.cx(), dismiss.cy(), 12.0, d_col);
                    c.draw_phosphor_icon("x", dismiss.inset(4.0, 4.0), moon, PhosphorWeight::Regular);
                    hits.push(Hit { rect: dismiss, action: AppAction::IslandLanDismiss });
                } else if let Some(osd) = osd_opt {
                    c.push_clip(pill_clip);
                    let green = Color::rgb_u8(93, 230, 145, 1.0);
                    let red = Color::rgb_u8(255, 86, 92, 1.0);
                    let icon_cx = pill.x + 24.0;
                    let icon_cy = pill.cy();
                    match osd.kind {
                        BannerKind::Volume => c.draw_apple_volume_icon(
                            RectF::new(icon_cx - 12.0, icon_cy - 12.0, 24.0, 24.0),
                            osd.pct,
                            osd.muted,
                            if osd.muted { red } else { white },
                            osd_pulse,
                        ),
                        BannerKind::Brightness => c.draw_apple_brightness_icon(
                            RectF::new(icon_cx - 12.0, icon_cy - 12.0, 24.0, 24.0),
                            osd_smooth_pct,
                            Color::rgb_u8(255, 246, 224, 0.98),
                        ),
                        BannerKind::Charging => c.draw_phosphor_icon(
                            "lightning",
                            RectF::new(icon_cx - 12.0, icon_cy - 12.0, 24.0, 24.0),
                            green,
                            PhosphorWeight::Fill,
                        ),
                        BannerKind::LowBattery => c.draw_phosphor_icon(
                            "battery-low",
                            RectF::new(icon_cx - 12.0, icon_cy - 12.0, 24.0, 24.0),
                            red,
                            PhosphorWeight::Duotone,
                        ),
                        BannerKind::TimerDone => {
                            let elapsed = 3.0 - osd.expires_at.saturating_duration_since(Instant::now()).as_secs_f32();
                            c.fill_circle(icon_cx, icon_cy, 4.0, if (elapsed * 3.2).sin() > -0.1 { green } else { green.with_alpha(0.2) });
                        }
                        BannerKind::CapsLock | BannerKind::NumLock | BannerKind::ImeSwitch => {
                            let age = osd.triggered_at.elapsed().as_secs_f32();
                            let glow_a = (1.0 - (age / 0.45).min(1.0)) * 0.42;
                            let accent_c = if osd.active {
                                match osd.kind {
                                    BannerKind::CapsLock => Color::rgb_u8(48, 209, 88, 1.0),
                                    BannerKind::NumLock => Color::rgb_u8(90, 169, 255, 1.0),
                                    _ => Color::rgb_u8(255, 159, 10, 1.0),
                                }
                            } else {
                                Color::rgba(0.75, 0.78, 0.85, 0.78)
                            };
                            if glow_a > 0.01 {
                                c.fill_radial_glow(icon_cx, icon_cy, 22.0, accent_c.with_alpha(glow_a));
                            }
                            let icon_name = match osd.kind {
                                BannerKind::CapsLock => "caps-lock",
                                BannerKind::NumLock => "num-lock",
                                _ => "globe",
                            };
                            c.draw_phosphor_icon(
                                icon_name,
                                RectF::new(icon_cx - 10.5, icon_cy - 10.5, 21.0, 21.0),
                                accent_c,
                                PhosphorWeight::Regular,
                            );
                        }
                        BannerKind::BtLow => {
                            let age = osd.triggered_at.elapsed().as_secs_f32();
                            let glow_a = (1.0 - (age / 0.5).min(1.0)) * 0.40;
                            if glow_a > 0.01 {
                                c.fill_radial_glow(icon_cx, icon_cy, 22.0, red.with_alpha(glow_a));
                            }
                            c.draw_phosphor_icon(
                                "bluetooth",
                                RectF::new(icon_cx - 10.5, icon_cy - 10.5, 21.0, 21.0),
                                red,
                                PhosphorWeight::Regular,
                            );
                        }
                        BannerKind::WindowMinimized => {
                            let age = osd.triggered_at.elapsed().as_secs_f32();
                            let glow_a = (1.0 - (age / 0.45).min(1.0)) * 0.38;
                            if glow_a > 0.01 {
                                c.fill_radial_glow(icon_cx, icon_cy, 22.0, Color::rgb_u8(90, 169, 255, glow_a));
                            }
                            if let Some(ref bmp) = osd_icon_bmp {
                                let ir = RectF::new(icon_cx - 11.0, icon_cy - 11.0, 22.0, 22.0);
                                c.with_rounded_clip_opacity(ir, 5.5, 1.0, |c| {
                                    c.draw_bitmap_cover_linear(ir, bmp, 1.0);
                                });
                                c.stroke_rounded_rect(ir, 5.5, Color::rgba(1.0, 1.0, 1.0, 0.22), 0.8);
                            } else {
                                c.draw_phosphor_icon(
                                    "app-window",
                                    RectF::new(icon_cx - 10.0, icon_cy - 10.0, 20.0, 20.0),
                                    Color::rgb_u8(110, 188, 255, 1.0),
                                    PhosphorWeight::Regular,
                                );
                            }
                        }
                        BannerKind::BtConnected => {
                            let age = osd.triggered_at.elapsed().as_secs_f32();
                            let glow_a = (1.0 - (age / 0.50).min(1.0)) * 0.42;
                            if glow_a > 0.01 {
                                c.fill_radial_glow(icon_cx, icon_cy, 22.0, Color::rgb_u8(10, 132, 255, glow_a));
                            }
                            c.fill_circle(icon_cx, icon_cy, 12.0, Color::rgb_u8(10, 132, 255, 0.24));
                            c.draw_phosphor_icon(
                                bt_kind_icon(osd.bt_kind),
                                RectF::new(icon_cx - 7.5, icon_cy - 7.5, 15.0, 15.0),
                                Color::rgb_u8(110, 188, 255, 1.0),
                                PhosphorWeight::Regular,
                            );
                        }
                    }
                    let pct_str = if matches!(osd.kind, BannerKind::Volume) && osd.muted { "静音".into() } else { format!("{}%", osd.pct) };
                    if matches!(osd.kind, BannerKind::Volume | BannerKind::Brightness) {
                        // Modern Apple continuous capsule HUD slider with smooth spring tracking
                        let track_x = pill.x + 48.0;
                        let track_w = (pill.w - 106.0).max(80.0);
                        let track_h = 6.5;
                        let track = RectF::new(track_x, pill.cy() - track_h * 0.5, track_w, track_h);
                        c.fill_rounded_rect(track, track_h * 0.5, Color::rgba(1.0, 1.0, 1.0, 0.16));
                        let ratio = if osd.muted { 0.0 } else { (osd_smooth_pct / 100.0).clamp(0.0, 1.0) };
                        if ratio > 0.008 {
                            let fill_w = (track.w * ratio).max(track_h);
                            let fill_r = RectF::new(track.x, track.y, fill_w.min(track.w), track_h);
                            let (c_left, c_right) = if osd.kind == BannerKind::Brightness {
                                (Color::rgb_u8(255, 242, 206, 0.96), Color::rgb_u8(255, 252, 244, 1.0))
                            } else {
                                (Color::rgba(0.92, 0.94, 0.99, 0.94), Color::rgba(1.0, 1.0, 1.0, 1.0))
                            };
                            c.fill_horizontal_gradient_rounded_rect(fill_r, track_h * 0.5, c_left, c_right);
                        }
                        c.draw_text(
                            &pct_str,
                            RectF::new(pill.right() - 52.0, pill.y, 40.0, pill.h),
                            11.5,
                            TextWeight::SemiBold,
                            if osd.muted { red } else { white.with_alpha(0.92) },
                            TextAlign::Right,
                        );
                    } else if matches!(osd.kind, BannerKind::CapsLock | BannerKind::NumLock | BannerKind::ImeSwitch) {
                        let sweep_t = (osd.triggered_at.elapsed().as_secs_f32() / 0.28).clamp(0.0, 1.0);
                        let eased = 1.0 - (1.0 - sweep_t).powi(3);
                        let accent_c = if osd.active {
                            match osd.kind {
                                BannerKind::CapsLock => green,
                                BannerKind::NumLock => Color::rgb_u8(90, 169, 255, 1.0),
                                _ => Color::rgb_u8(255, 159, 10, 1.0),
                            }
                        } else {
                            Color::rgba(0.75, 0.78, 0.85, 0.65)
                        };
                        c.draw_text(&osd.label, RectF::new(pill.x + 43.0, pill.y, 146.0, pill.h), 12.2, TextWeight::SemiBold, white, TextAlign::Left);
                        c.draw_text(&osd.badge, RectF::new(pill.right() - 94.0, pill.y, 48.0, pill.h), 11.5, TextWeight::Bold, accent_c, TextAlign::Right);
                        c.draw_arc_ring(
                            pill.right() - 27.0,
                            pill.cy(),
                            11.5,
                            2.8,
                            if osd.active { eased } else { 0.25 * eased },
                            Color::rgba(1.0, 1.0, 1.0, 0.14),
                            accent_c,
                        );
                    } else if osd.kind == BannerKind::WindowMinimized {
                        let sweep_t = (osd.triggered_at.elapsed().as_secs_f32() / 0.30).clamp(0.0, 1.0);
                        let eased = 1.0 - (1.0 - sweep_t).powi(3);
                        let accent = Color::rgb_u8(100, 182, 255, 1.0);
                        c.draw_text(&osd.label, RectF::new(pill.x + 44.0, pill.y, 134.0, pill.h), 12.0, TextWeight::SemiBold, white, TextAlign::Left);
                        c.draw_text(&osd.badge, RectF::new(pill.right() - 98.0, pill.y, 52.0, pill.h), 11.2, TextWeight::Bold, accent, TextAlign::Right);
                        c.draw_arc_ring(pill.right() - 27.0, pill.cy(), 11.5, 2.8, eased, Color::rgba(1.0, 1.0, 1.0, 0.14), accent);
                        c.draw_phosphor_icon("check", RectF::new(pill.right() - 32.0, pill.cy() - 5.0, 10.0, 10.0), accent.with_alpha(eased), PhosphorWeight::Regular);
                    } else if osd.kind == BannerKind::BtConnected {
                        let sweep_t = (osd.triggered_at.elapsed().as_secs_f32() / 0.32).clamp(0.0, 1.0);
                        let eased = 1.0 - (1.0 - sweep_t).powi(3);
                        c.draw_text(&osd.label, RectF::new(pill.x + 44.0, pill.y, 134.0, pill.h), 12.0, TextWeight::SemiBold, white, TextAlign::Left);
                        if osd.has_pct {
                            let bat_col = bt_battery_color(osd.pct);
                            c.draw_text(&osd.badge, RectF::new(pill.right() - 94.0, pill.y, 48.0, pill.h), 11.8, TextWeight::Bold, bat_col, TextAlign::Right);
                            c.draw_arc_ring(pill.right() - 27.0, pill.cy(), 12.0, 3.0, (osd.pct as f32 / 100.0) * eased, Color::rgba(1.0, 1.0, 1.0, 0.16), bat_col);
                        } else {
                            let bt_blue = Color::rgb_u8(88, 178, 255, 1.0);
                            c.draw_text(&osd.badge, RectF::new(pill.right() - 98.0, pill.y, 52.0, pill.h), 11.2, TextWeight::Bold, bt_blue, TextAlign::Right);
                            c.draw_arc_ring(pill.right() - 27.0, pill.cy(), 11.5, 2.8, eased, Color::rgba(1.0, 1.0, 1.0, 0.14), bt_blue);
                            c.draw_phosphor_icon("check", RectF::new(pill.right() - 32.0, pill.cy() - 5.0, 10.0, 10.0), bt_blue.with_alpha(eased), PhosphorWeight::Regular);
                        }
                    } else {
                        if osd.kind != BannerKind::TimerDone {
                            c.draw_text(&osd.label, RectF::new(pill.x + 43.0, pill.y, 132.0, pill.h), 12.0, TextWeight::SemiBold, white, TextAlign::Left);
                        }
                        if osd.kind == BannerKind::TimerDone {
                            let elapsed = 3.0 - osd.expires_at.saturating_duration_since(Instant::now()).as_secs_f32();
                            let color = if (elapsed * 3.2).sin() > -0.1 { green } else { green.with_alpha(0.2) };
                            c.draw_text(&osd.label, RectF::new(pill.x + 40.0, pill.y, 145.0, pill.h), 13.0, TextWeight::Bold, color, TextAlign::Left);
                        } else {
                            let is_low = matches!(osd.kind, BannerKind::LowBattery | BannerKind::BtLow);
                            let sweep_t = (osd.triggered_at.elapsed().as_secs_f32() / 0.30).clamp(0.0, 1.0);
                            c.draw_text(&pct_str, RectF::new(pill.x + 150.0, pill.y, 50.0, pill.h), 12.0, TextWeight::Bold, if is_low { red } else { white }, TextAlign::Right);
                            c.draw_arc_ring(pill.right()-27.0, pill.cy(), 12.0, 3.0, (osd.pct as f32 / 100.0) * sweep_t, Color::rgba(1.0,1.0,1.0,0.16), if is_low { red } else { green });
                        }
                    }
                    c.pop_clip();
                } else {
                    c.push_clip(pill_clip);
                    if slot.slot == "timer" {
                        // Minimal Atoll Timer Live Activity:
                        // Left: green/amber radial ring (no redundant text label).
                        // Right: crisp white countdown + hairline progress bar + two dark-gray circular buttons.
                        let pad_x = if is_notch_mode { 18.0 } else { 12.0 };
                        let timer_green = if timer_running {
                            Color::rgb_u8(48, 209, 88, 1.0)
                        } else {
                            Color::rgb_u8(255, 159, 10, 0.85)
                        };
                        let remain = if timer_total_sec > 0 {
                            (timer_remaining_sec as f32 / timer_total_sec as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let sweep_angle = (1.0 - remain) * std::f32::consts::TAU;
                        let ring_rect = RectF::new(pill.x + pad_x, pill.cy() - 12.0, 24.0, 24.0);
                        c.draw_apple_timer_ring(ring_rect, remain, timer_running, sweep_angle);

                        let mins = timer_remaining_sec / 60;
                        let secs = timer_remaining_sec % 60;
                        let close = RectF::new(pill.right() - pad_x - 24.0, pill.cy() - 12.0, 24.0, 24.0);
                        let pause = RectF::new(close.x - 32.0, pill.cy() - 12.0, 24.0, 24.0);
                        let time_r = RectF::new(pause.x - 76.0, pill.cy() - 14.0, 66.0, 19.0);
                        c.draw_text(
                            &format!("{mins}:{secs:02}"),
                            time_r,
                            16.0,
                            TextWeight::Bold,
                            white,
                            TextAlign::Right,
                        );
                        let mini_bar = RectF::new(pause.x - 52.0, pill.cy() + 7.5, 42.0, 2.5);
                        c.fill_rounded_rect(mini_bar, 1.25, Color::rgba(1.0, 1.0, 1.0, 0.18));
                        if remain > 0.01 {
                            c.fill_rounded_rect(
                                RectF::new(mini_bar.x, mini_bar.y, (mini_bar.w * remain).max(2.5), mini_bar.h),
                                1.25,
                                timer_green,
                            );
                        }

                        let p_hov = hover_pos.is_some_and(|(hx, hy)| pause.contains(hx, hy));
                        let c_hov = hover_pos.is_some_and(|(hx, hy)| close.contains(hx, hy));
                        c.fill_circle(pause.cx(), pause.cy(), 12.0, Color::rgba(1.0, 1.0, 1.0, if p_hov { 0.26 } else { 0.15 }));
                        c.fill_circle(close.cx(), close.cy(), 12.0, Color::rgba(1.0, 1.0, 1.0, if c_hov { 0.26 } else { 0.15 }));
                        c.draw_phosphor_icon(
                            if timer_running { "pause" } else { "play" },
                            pause.inset(6.5, 6.5),
                            white,
                            PhosphorWeight::Fill,
                        );
                        c.draw_phosphor_icon("x", close.inset(7.0, 7.0), white, PhosphorWeight::Regular);
                        hits.push(Hit { rect: pause, action: AppAction::IslandTimerToggle });
                        hits.push(Hit { rect: close, action: AppAction::IslandTimerCancel });
                        c.pop_clip();
                    } else {
                    // Compact media: circular cover on left + live lyric/title in center + album-accent equalizer bars on right.
                    if slot.slot == "media" {
                        let pad_x = if is_notch_mode { 16.0 } else { 8.0 };
                        let art = RectF::new(pill.x + pad_x, pill.cy() - 11.0, 22.0, 22.0);
                        if let Some(ref bmp) = sharp_cover {
                            c.fill_rounded_bitmap_cover(art, 11.0, bmp);
                        } else {
                            c.fill_circle(art.cx(), art.cy(), 11.0, Color::rgb_u8(52, 58, 72, 1.0));
                            c.fill_circle(art.cx() + 2.0, art.cy() - 2.0, 4.0, media_accent.with_alpha(0.85));
                        }
                        let base_x = pill.right() - pad_x - 16.0;
                        let cy = pill.cy();
                        for i in 0..4 {
                            let phase = wave_phase + i as f32 * 1.45;
                            let h = if st.media.playing {
                                4.0 + ((phase.sin() * 0.5 + 0.5) * 11.0)
                            } else {
                                3.0
                            };
                            c.fill_rounded_rect(
                                RectF::new(base_x + i as f32 * 4.0, cy - h * 0.5, 2.5, h),
                                1.25,
                                media_accent,
                            );
                        }
                        let lyric_text = if !slot.badge_text.is_empty() {
                            slot.badge_text.as_str()
                        } else {
                            st.media.title.as_str()
                        };
                        if !lyric_text.is_empty() && pill.w > 110.0 {
                            c.draw_text(
                                lyric_text,
                                RectF::new(art.right() + 8.0, pill.y, (base_x - art.right() - 16.0).max(40.0), pill.h - 1.5),
                                12.0,
                                TextWeight::Medium,
                                white,
                                TextAlign::Center,
                            );
                        }
                        if st.media.dur_sec > 1.0 {
                            let ratio = (live_pos_sec / st.media.dur_sec).clamp(0.0, 1.0) as f32;
                            let track_w = (pill.w - pad_x * 2.0 - 16.0).max(20.0);
                            let track_x = pill.x + pad_x + 8.0;
                            let track_y = pill.bottom() - 2.4;
                            c.fill_rounded_rect(RectF::new(track_x, track_y, track_w, 1.5), 0.75, Color::rgba(1.0, 1.0, 1.0, 0.12));
                            c.fill_rounded_rect(RectF::new(track_x, track_y, track_w * ratio, 1.5), 0.75, media_accent.with_alpha(0.88));
                        }
                    } else if slot.slot != "idle" {
                        let dot_col = if slot.is_alert {
                            theme.warn
                        } else if slot.slot == "media" {
                            moon.with_alpha(0.7)
                        } else if slot.slot == "timer" {
                            theme.accent
                        } else {
                            Color::rgba(1.0, 1.0, 1.0, 0.35)
                        };
                        c.fill_circle(pill.x + 16.0, pill.cy(), 3.6, dot_col);
                    }
                    let text = if slot.badge_text.is_empty() {
                        "MacDesk".to_string()
                    } else {
                        slot.badge_text.clone()
                    };
                    if slot.slot != "media" && slot.slot != "idle" {
                        let text_left = 26.0;
                        c.draw_text(
                            &text,
                            RectF::new(
                                pill.x + text_left,
                                pill.y,
                                (pill.w - text_left - 14.0).max(40.0),
                                pill.h,
                            ),
                            12.0,
                            TextWeight::Medium,
                            white,
                            TextAlign::Center,
                        );
                    }
                    // Resident Weather + Bluetooth Battery strip (inline in idle pill OR hover-split left-wing capsule)
                    let draw_resident_contents =
                        |c: &GlassCanvas<'_>, container: RectF, content_x: f32, alpha: f32| {
                            let mut rx_cur = content_x;
                            if res.show_weather {
                                let icon = moonisle_win32::weather::wmo_icon_name(
                                    snap.weather.wmo_code,
                                    snap.weather.is_day,
                                );
                                let icon_col = if snap.weather.wmo_code == 0 && snap.weather.is_day {
                                    Color::rgb_u8(255, 214, 10, alpha)
                                } else {
                                    white.with_alpha(0.92 * alpha)
                                };
                                c.draw_phosphor_icon(
                                    icon,
                                    RectF::new(rx_cur, container.cy() - 7.5, 15.0, 15.0),
                                    icon_col,
                                    PhosphorWeight::Regular,
                                );
                                c.draw_text(
                                    &format!("{:.0}°", snap.weather.temp_c.round()),
                                    RectF::new(rx_cur + 17.0, container.y, 35.0, container.h),
                                    11.5,
                                    TextWeight::SemiBold,
                                    white.with_alpha(alpha),
                                    TextAlign::Left,
                                );
                                rx_cur += res.w_weather;
                            }
                            if res.show_weather && !res.bt.is_empty() {
                                c.draw_line(
                                    rx_cur + 5.0,
                                    container.cy() - 6.5,
                                    rx_cur + 5.0,
                                    container.cy() + 6.5,
                                    Color::rgba(1.0, 1.0, 1.0, 0.16 * alpha),
                                    1.0,
                                );
                                rx_cur += res.sep;
                            }
                            for dev in &res.bt {
                                let pct = dev.battery;
                                let col = pct
                                    .map(bt_battery_color)
                                    .unwrap_or(white.with_alpha(0.75))
                                    .with_alpha(alpha);
                                let ring_cx = rx_cur + 9.0;
                                let ring_cy = container.cy();
                                if let Some(p) = pct {
                                    c.draw_arc_ring(
                                        ring_cx,
                                        ring_cy,
                                        8.5,
                                        1.8,
                                        p as f32 / 100.0,
                                        Color::rgba(1.0, 1.0, 1.0, 0.18 * alpha),
                                        col,
                                    );
                                } else {
                                    c.stroke_circle(
                                        ring_cx,
                                        ring_cy,
                                        8.5,
                                        Color::rgba(1.0, 1.0, 1.0, 0.24 * alpha),
                                        1.4,
                                    );
                                }
                                c.draw_phosphor_icon(
                                    bt_kind_icon(dev.kind),
                                    RectF::new(ring_cx - 4.8, ring_cy - 4.8, 9.6, 9.6),
                                    white.with_alpha(0.92 * alpha),
                                    PhosphorWeight::Regular,
                                );
                                if let Some(p) = pct {
                                    c.draw_text(
                                        &format!("{p}"),
                                        RectF::new(rx_cur + 20.0, container.y, 28.0, container.h),
                                        10.8,
                                        TextWeight::SemiBold,
                                        if p <= 20 { col } else { white.with_alpha(0.92 * alpha) },
                                        TextAlign::Left,
                                    );
                                    rx_cur += 52.0;
                                } else {
                                    rx_cur += 24.0;
                                }
                            }
                        };
                    if idle_inline_res {
                        draw_resident_contents(c, pill, pill.cx() - res_content_w * 0.5, 1.0);
                    }
                    c.pop_clip();
                    if !idle_inline_res {
                        if let Some(wg) = left_wing_geom {
                            if wg.content_alpha > 0.01 {
                                let c_scale = 0.88 + 0.12 * wg.content_alpha;
                                let c_dx = (1.0 - wg.content_alpha) * 10.0;
                                c.with_rounded_clip_opacity(
                                    left_wing_rect.inset(1.0, 0.5),
                                    wg.wing_r,
                                    wg.content_alpha,
                                    |c| {
                                        c.with_opacity_transform(
                                            left_wing_rect,
                                            1.0,
                                            c_dx,
                                            0.0,
                                            c_scale,
                                            (left_wing_rect.cx(), left_wing_rect.cy()),
                                            |c| {
                                                draw_resident_contents(
                                                    c,
                                                    left_wing_rect,
                                                    left_wing_rect.x + pad_x,
                                                    1.0,
                                                );
                                            },
                                        );
                                    },
                                );
                            }
                        }
                    }
                    if show_satellite && !satellite_rect.w.is_nan() && satellite_rect.w > 1.0 {
                        let r = satellite_rect;
                        let s_hov = hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy));
                        if s_hov {
                            c.fill_circle(r.cx(), r.cy(), r.w * 0.5 + 3.0, theme.accent.with_alpha(0.22));
                        }
                        c.fill_circle(r.cx(), r.cy(), r.w * 0.5, pure_black);
                        if !is_notch_mode {
                            c.stroke_circle(
                                r.cx(),
                                r.cy(),
                                r.w * 0.5 - 0.5,
                                Color::rgba(1.0, 1.0, 1.0, if s_hov { 0.36 } else { 0.14 }),
                                if s_hov { 1.2 } else { 1.0 },
                            );
                        }
                        c.draw_launchpad_glyph(r.inset(6.5, 6.5), if s_hov { 1.0 } else { 0.88 });
                    }
                    }
                }
                return;
            }

            // ---- Unified 34px Atoll Icon Header with Mercury Highlight Capsule & Staggered Mist Entry ----
            let hdr_pad_x = hdr_pad_x_pre;
            let hdr_y = pill.y + 8.0;
            let body = RectF::new(pill.x + hdr_pad_x, pill.y + 42.0, pill.w - hdr_pad_x * 2.0, (pill.h - 54.0).max(20.0));
            c.push_clip(pill.inset(3.0, 3.0));

            // Velocity-stretched flowing mercury capsule behind active tab
            if content_alpha > 0.02 {
                let vel_stretch = (tab_pill_vel * 0.024).clamp(-18.0, 18.0);
                let (mx, mw) = if vel_stretch >= 0.0 {
                    (tab_pill_x_val - vel_stretch, tab_pill_w_val + vel_stretch)
                } else {
                    (tab_pill_x_val, tab_pill_w_val - vel_stretch)
                };
                let merc = RectF::new(mx, hdr_y, mw.max(28.0), 28.0);
                c.fill_rounded_rect(merc, 14.0, Color::rgba(1.0, 1.0, 1.0, 0.14 * content_alpha));
                c.stroke_rounded_rect(merc, 14.0, Color::rgba(1.0, 1.0, 1.0, 0.22 * content_alpha), 0.75);
            }

            let mut tx = pill.x + hdr_pad_x;
            for (idx, t) in tabs.iter().enumerate() {
                let active = t.id == active_tab;
                let tw = if active {
                    28.0 + 38.0 * tab_label_p
                } else {
                    28.0
                };
                let tr = RectF::new(tx, hdr_y, tw, 28.0);
                let icon_box = RectF::new(tx, hdr_y, 28.0, 28.0);
                let hov = hover_pos.is_some_and(|(hx, hy)| tr.contains(hx, hy));
                let stagger = ((content_alpha - idx as f32 * 0.055) / 0.78).clamp(0.0, 1.0);
                let item_dy = (1.0 - stagger) * 5.0;
                if !active && hov && stagger > 0.2 {
                    c.fill_rounded_rect(tr, 14.0, Color::rgba(1.0, 1.0, 1.0, 0.08 * stagger));
                }
                c.with_opacity_transform(
                    tr,
                    stagger,
                    0.0,
                    item_dy,
                    0.92 + 0.08 * stagger,
                    (icon_box.cx(), icon_box.cy()),
                    |c| {
                        c.draw_island_tab_icon(
                            &t.id,
                            icon_box,
                            if active || hov { white } else { Color::rgba(1.0, 1.0, 1.0, 0.54) },
                        );
                        if t.id == "windows" && !active && has_minimized_windows {
                            c.fill_circle(
                                icon_box.right() - 5.0,
                                icon_box.y + 6.5,
                                2.6,
                                Color::rgb_u8(10, 132, 255, 1.0),
                            );
                        }
                        if active && tab_label_p > 0.18 {
                            let la = ((tab_label_p - 0.18) / 0.82).clamp(0.0, 1.0);
                            c.draw_text(
                                tab_short_label(&t.id),
                                RectF::new(tx + 25.0, hdr_y, (tw - 29.0).max(0.0), 28.0),
                                11.2,
                                TextWeight::SemiBold,
                                white.with_alpha(la),
                                TextAlign::Left,
                            );
                        }
                    },
                );
                if allow_expanded_hits {
                    tab_hits.push((tr, t.id.clone()));
                }
                tx += tw + 6.0;
            }

            // Right header controls: Launchpad, Keep Awake, Settings + Apple filled battery capsule
            let mut rx = pill.right() - hdr_pad_x;
            c.with_opacity_transform(
                RectF::new(pill.cx(), hdr_y - 2.0, pill.w * 0.5, 32.0),
                content_alpha,
                0.0,
                content_dy * 0.6,
                1.0,
                (pill.right() - hdr_pad_x, hdr_y + 14.0),
                |c| {
                    if has_battery {
                        let bat_w = 33.0;
                        let bat_h = 16.0;
                        rx -= bat_w;
                        c.draw_apple_battery_capsule(
                            RectF::new(rx, hdr_y + (28.0 - bat_h) * 0.5, bat_w, bat_h),
                            battery_pct,
                            battery_charging,
                        );
                        rx -= 10.0;
                    }
                    for (icon, active_tint, action) in [
                        ("gear", None, AppAction::OpenSettings),
                        (
                            "lightning",
                            if st.keep_awake {
                                Some(Color::rgb_u8(255, 159, 10, 1.0))
                            } else {
                                None
                            },
                            AppAction::ToggleKeepAwake,
                        ),
                        ("launchpad", None, AppAction::ToggleLaunchpad),
                    ] {
                        rx -= 26.0;
                        let br = RectF::new(rx, hdr_y + 1.0, 26.0, 26.0);
                        let hov = hover_pos.is_some_and(|(hx, hy)| br.contains(hx, hy));
                        if hov {
                            c.fill_rounded_rect(br, 13.0, Color::rgba(1.0, 1.0, 1.0, 0.14));
                        }
                        if icon == "launchpad" {
                            c.draw_launchpad_glyph(br.inset(5.5, 5.5), if hov { 1.0 } else { 0.88 });
                        } else {
                            let col = active_tint.unwrap_or_else(|| {
                                if hov {
                                    white
                                } else {
                                    Color::rgba(1.0, 1.0, 1.0, 0.72)
                                }
                            });
                            let weight = if active_tint.is_some() {
                                PhosphorWeight::Fill
                            } else {
                                PhosphorWeight::Regular
                            };
                            c.draw_phosphor_icon(icon, br.inset(5.5, 5.5), col, weight);
                        }
                        if allow_expanded_hits {
                            hits.push(Hit { rect: br, action });
                        }
                        rx -= 6.0;
                    }
                },
            );

            let draw_tab_body = |tab_id: &str, c: &GlassCanvas<'_>, allow_hits: bool, hits: &mut Vec<Hit>| {
                match tab_id {
                "media" => {
                    // Left column: Atoll 88x88 cover + ambient glow + thick progress slider + pure-white controls
                    let lyr_w = 190.0;
                    let col_gap = 18.0;
                    let player_w = (body.w - lyr_w - col_gap * 2.0 - 1.0).max(240.0);
                    let div_x = body.x + player_w + col_gap;

                    let art_slot = RectF::new(body.x, body.cy() - 44.0, 88.0, 88.0);
                    if st.media.playing {
                        c.fill_radial_glow(art_slot.cx(), art_slot.cy(), 58.0, media_accent.with_alpha(0.32));
                    }
                    let art_sz = if st.media.playing { 88.0 } else { 76.0 };
                    let art = RectF::new(
                        art_slot.cx() - art_sz * 0.5,
                        art_slot.cy() - art_sz * 0.5,
                        art_sz,
                        art_sz,
                    );
                    if let Some(ref bmp) = sharp_cover {
                        c.fill_rounded_bitmap_cover(art, 13.0, bmp);
                        if !st.media.playing {
                            c.fill_rounded_rect(art, 13.0, Color::rgba(0.0, 0.0, 0.0, 0.34));
                        }
                    } else {
                        c.fill_gradient_rounded_rect(
                            art,
                            13.0,
                            Color::rgb_u8(42, 48, 62, 1.0),
                            Color::rgb_u8(18, 22, 32, 1.0),
                        );
                        c.fill_circle(art.cx(), art.cy(), 14.0, media_accent.with_alpha(0.38));
                    }
                    // Protruding bottom-right source app badge (Atoll signature detail)
                    let badge = RectF::new(art_slot.right() - 16.0, art_slot.bottom() - 16.0, 22.0, 22.0);
                    c.fill_gradient_rounded_rect(
                        badge,
                        6.0,
                        Color::rgb_u8(242, 244, 248, 0.96),
                        Color::rgb_u8(208, 214, 224, 0.96),
                    );
                    c.stroke_rounded_rect(badge, 6.0, Color::rgba(1.0, 1.0, 1.0, 0.25), 0.7);
                    c.draw_phosphor_icon(
                        "music-notes",
                        badge.inset(4.5, 4.5),
                        Color::rgb_u8(18, 18, 22, 0.92),
                        PhosphorWeight::Fill,
                    );

                    // Song title, album-tinted artist, thick slider, pure white frameless controls
                    let meta_x = art_slot.right() + 16.0;
                    let meta_w = (body.x + player_w - meta_x).max(120.0);
                    let title = if st.media.title.is_empty() {
                        "未在播放"
                    } else {
                        &st.media.title
                    };
                    let artist = if st.media.artist.is_empty() {
                        st.media.app_name.as_str()
                    } else {
                        &st.media.artist
                    };
                    c.draw_text_ex(
                        title,
                        RectF::new(meta_x, art_slot.y - 2.0, meta_w, 22.0),
                        15.5,
                        TextWeight::Bold,
                        white,
                        TextAlign::Left,
                        false,
                        true,
                    );
                    c.draw_text_ex(
                        artist,
                        RectF::new(meta_x, art_slot.y + 20.0, meta_w, 18.0),
                        12.5,
                        TextWeight::Medium,
                        media_accent,
                        TextAlign::Left,
                        false,
                        true,
                    );

                    // Atoll thick progress capsule (7px resting -> 11px on hover)
                    let slider_band = RectF::new(meta_x, art_slot.y + 42.0, meta_w, 16.0);
                    let slider_hov = hover_pos.is_some_and(|(hx, hy)| slider_band.contains(hx, hy));
                    let bar_h = if slider_hov { 11.0 } else { 7.0 };
                    let bar_r = bar_h * 0.5;
                    let bar_rect = RectF::new(meta_x, slider_band.cy() - bar_r, meta_w, bar_h);
                    let ratio = if st.media.dur_sec > 1.0 {
                        (live_pos_sec / st.media.dur_sec).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };
                    c.fill_rounded_rect(bar_rect, bar_r, Color::rgba(1.0, 1.0, 1.0, 0.17));
                    if ratio > 0.005 {
                        c.fill_rounded_rect(
                            RectF::new(bar_rect.x, bar_rect.y, (bar_rect.w * ratio).max(bar_h).min(bar_rect.w), bar_h),
                            bar_r,
                            white,
                        );
                    }
                    let fmt_ms = |secs: f64| -> String {
                        let s = secs.max(0.0).floor() as u64;
                        format!("{}:{:02}", s / 60, s % 60)
                    };
                    let ts_y = slider_band.bottom() + 1.0;
                    c.draw_text(&fmt_ms(live_pos_sec), RectF::new(meta_x, ts_y, 44.0, 14.0), 11.0, TextWeight::Medium, media_accent, TextAlign::Left);
                    c.draw_text(&fmt_ms(st.media.dur_sec), RectF::new(meta_x + meta_w - 44.0, ts_y, 44.0, 14.0), 11.0, TextWeight::Medium, media_accent, TextAlign::Right);

                    // Pure-white frameless transport row (no solid white circle behind Play)
                    let ctrl_cy = art_slot.bottom() + 12.0;
                    let step = meta_w / 4.0;
                    let prev_r = RectF::new(meta_x + step * 0.5 - 17.0, ctrl_cy - 17.0, 34.0, 34.0);
                    let play_r = RectF::new(meta_x + step * 1.5 - 19.0, ctrl_cy - 19.0, 38.0, 38.0);
                    let next_r = RectF::new(meta_x + step * 2.5 - 17.0, ctrl_cy - 17.0, 34.0, 34.0);
                    let mute_r = RectF::new(meta_x + step * 3.5 - 17.0, ctrl_cy - 17.0, 34.0, 34.0);

                    for (r, kind, action) in [
                        (prev_r, "prev", AppAction::MediaControl("prev")),
                        (
                            play_r,
                            if st.media.playing { "pause" } else { "play" },
                            AppAction::MediaControl("toggle"),
                        ),
                        (next_r, "next", AppAction::MediaControl("next")),
                        (
                            mute_r,
                            if master_muted { "muted" } else { "volume" },
                            AppAction::ToggleMasterMute,
                        ),
                    ] {
                        let hov = hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy));
                        if hov {
                            c.fill_rounded_rect(r, r.w * 0.5, Color::rgba(1.0, 1.0, 1.0, 0.12));
                        }
                        let icon_col = if kind == "muted" {
                            media_accent
                        } else {
                            white
                        };
                        let icon_pad = if r.w > 36.0 { r.inset(1.0, 1.0) } else { r };
                        c.draw_transport_icon(kind, icon_pad, icon_col);
                        hits.push(Hit { rect: r, action });
                    }

                    // Hairline vertical divider
                    c.draw_line(
                        div_x,
                        body.y + 10.0,
                        div_x,
                        body.bottom() - 10.0,
                        Color::rgba(1.0, 1.0, 1.0, 0.10),
                        1.0,
                    );

                    // Right column: Synced Karaoke Lyrics (clean, zero instructional labels)
                    let lx = div_x + col_gap;
                    let lyric_rect = RectF::new(lx, body.y + 22.0, lyr_w, 46.0);
                    let live_lyric_pos = (live_pos_sec + st.media.lyric_offset_sec).max(0.0);
                    let sung_dim = Color::rgba(1.0, 1.0, 1.0, 0.34);
                    if !st.media.lyric_words.is_empty() {
                        let word_slices: Vec<(&str, f64, f64)> = st
                            .media
                            .lyric_words
                            .iter()
                            .map(|w| (w.text.as_str(), w.start_sec, w.dur_sec))
                            .collect();
                        c.draw_serif_text_karaoke_words(
                            &word_slices,
                            live_lyric_pos,
                            lyric_rect,
                            16.5,
                            TextWeight::Bold,
                            sung_dim,
                            white,
                        );
                    } else {
                        let cur_lyric = if !st.media.lyric_cur.is_empty() {
                            st.media.lyric_cur.as_str()
                        } else if st.media.active {
                            title
                        } else {
                            ""
                        };
                        if !cur_lyric.is_empty() {
                            let live_prog = if st.media.lyric_cur.is_empty() {
                                1.0
                            } else if st.media.lyric_line_end > st.media.lyric_line_start {
                                let span = (st.media.lyric_line_end - st.media.lyric_line_start).max(0.4);
                                ((live_lyric_pos - st.media.lyric_line_start) / span).clamp(0.0, 1.0) as f32
                            } else {
                                st.media.lyric_progress
                            };
                            c.draw_serif_text_karaoke(
                                cur_lyric,
                                lyric_rect,
                                16.5,
                                TextWeight::Bold,
                                sung_dim,
                                white,
                                live_prog,
                            );
                        }
                    }
                    if !st.media.lyric_next.is_empty() {
                        c.draw_text_ex(
                            &st.media.lyric_next,
                            RectF::new(lx, lyric_rect.bottom() + 4.0, lyr_w, 20.0),
                            11.5,
                            TextWeight::Normal,
                            Color::rgba(1.0, 1.0, 1.0, 0.44),
                            TextAlign::Left,
                            false,
                            true,
                        );
                    }
                    // Subtle offset nudge pills tucked cleanly at bottom-right
                    let nud_minus = RectF::new(lx + lyr_w - 72.0, body.bottom() - 22.0, 34.0, 20.0);
                    let nud_plus = RectF::new(lx + lyr_w - 34.0, body.bottom() - 22.0, 34.0, 20.0);
                    for (r, lbl, delta) in [(nud_minus, "-0.5", -0.5), (nud_plus, "+0.5", 0.5)] {
                        let hov = hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy));
                        c.fill_rounded_rect(r, 6.0, Color::rgba(1.0, 1.0, 1.0, if hov { 0.15 } else { 0.06 }));
                        c.draw_text(lbl, r, 10.5, TextWeight::Medium, if hov { white } else { Color::rgba(1.0, 1.0, 1.0, 0.52) }, TextAlign::Center);
                        hits.push(Hit {
                            rect: r,
                            action: AppAction::LyricOffsetNudge(delta),
                        });
                    }
                }
                "focus" => {
                    // Atoll Dual-Column Timer: Left active controls + countdown + progress, Right preset cards
                    let amber = Color::rgb_u8(255, 159, 10, 1.0);
                    let preset_w = 180.0;
                    let col_gap = 18.0;
                    let left_w = (body.w - preset_w - col_gap * 2.0 - 1.0).max(200.0);
                    let div_x = body.x + left_w + col_gap;

                    let mins = self.timer_remaining_sec / 60;
                    let secs = self.timer_remaining_sec % 60;
                    let prog = if self.timer_total_sec > 0 {
                        (self.timer_remaining_sec as f32 / self.timer_total_sec as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };

                    let btn_y = body.y + 24.0;
                    let b_toggle = RectF::new(body.x, btn_y, 42.0, 42.0);
                    let b_cancel = RectF::new(b_toggle.right() + 10.0, btn_y, 42.0, 42.0);
                    let t_hov = hover_pos.is_some_and(|(x, y)| b_toggle.contains(x, y));
                    let c_hov = hover_pos.is_some_and(|(x, y)| b_cancel.contains(x, y));
                    c.fill_circle(b_toggle.cx(), b_toggle.cy(), 21.0, Color::rgb_u8(255, 159, 10, if t_hov { 0.36 } else { 0.26 }));
                    c.fill_circle(b_cancel.cx(), b_cancel.cy(), 21.0, Color::rgba(1.0, 1.0, 1.0, if c_hov { 0.24 } else { 0.14 }));
                    c.draw_phosphor_icon(
                        if self.timer_running { "pause" } else { "play" },
                        b_toggle.inset(12.0, 12.0),
                        amber,
                        PhosphorWeight::Fill,
                    );
                    c.draw_phosphor_icon("x", b_cancel.inset(13.0, 13.0), white, PhosphorWeight::Regular);
                    hits.push(Hit { rect: b_toggle, action: AppAction::IslandTimerToggle });
                    hits.push(Hit { rect: b_cancel, action: AppAction::IslandTimerCancel });

                    c.draw_text(
                        if self.timer_running { "专注计时中" } else { "已暂停" },
                        RectF::new(b_cancel.right() + 12.0, btn_y - 2.0, body.x + left_w - (b_cancel.right() + 12.0), 16.0),
                        11.5,
                        TextWeight::Medium,
                        Color::rgba(1.0, 1.0, 1.0, 0.54),
                        TextAlign::Right,
                    );
                    c.draw_text(
                        &format!("{mins:02}:{secs:02}"),
                        RectF::new(b_cancel.right() + 12.0, btn_y + 12.0, body.x + left_w - (b_cancel.right() + 12.0), 34.0),
                        32.0,
                        TextWeight::Bold,
                        amber,
                        TextAlign::Right,
                    );

                    let bar = RectF::new(body.x, body.y + 84.0, left_w, 5.0);
                    c.fill_rounded_rect(bar, 2.5, Color::rgba(1.0, 1.0, 1.0, 0.14));
                    if prog > 0.005 {
                        c.fill_rounded_rect(RectF::new(bar.x, bar.y, (bar.w * prog).max(5.0), bar.h), 2.5, amber);
                    }

                    if !cfg.island.note.is_empty() {
                        let note_r = RectF::new(body.x, body.bottom() - 28.0, left_w, 26.0);
                        c.fill_rounded_rect(note_r, 8.0, Color::rgba(1.0, 1.0, 1.0, 0.06));
                        c.draw_text_ex(&cfg.island.note, note_r.inset(10.0, 0.0), 11.0, TextWeight::Normal, muted, TextAlign::Left, false, true);
                    }

                    // Hairline vertical divider
                    c.draw_line(
                        div_x,
                        body.y + 6.0,
                        div_x,
                        body.bottom() - 6.0,
                        Color::rgba(1.0, 1.0, 1.0, 0.12),
                        1.0,
                    );

                    // Right column: preset cards
                    let px = div_x + col_gap;
                    let presets = [
                        (5u32, "短暂休息", Color::rgb_u8(90, 169, 255, 1.0)),
                        (10u32, "泡茶计时", Color::rgb_u8(48, 209, 88, 1.0)),
                        (25u32, "番茄专注", amber),
                        (45u32, "深度工作", Color::rgb_u8(191, 90, 242, 1.0)),
                    ];
                    let card_h = 28.0;
                    let gap_y = 6.0;
                    let total_h = presets.len() as f32 * card_h + (presets.len() - 1) as f32 * gap_y;
                    let mut py = body.cy() - total_h * 0.5;
                    for (minutes, label, dot_col) in presets {
                        let card = RectF::new(px, py, preset_w, card_h);
                        let active = self.timer_total_sec == minutes * 60;
                        let hov = hover_pos.is_some_and(|(x, y)| card.contains(x, y));
                        let bg = if active {
                            Color::rgba(1.0, 1.0, 1.0, 0.14)
                        } else if hov {
                            Color::rgba(1.0, 1.0, 1.0, 0.10)
                        } else {
                            Color::rgba(1.0, 1.0, 1.0, 0.06)
                        };
                        c.fill_rounded_rect(card, 9.0, bg);
                        if active {
                            c.stroke_rounded_rect(card, 9.0, Color::rgba(1.0, 1.0, 1.0, 0.16), 0.9);
                        }
                        c.fill_circle(card.x + 12.0, card.cy(), 3.6, dot_col);
                        c.draw_text(label, RectF::new(card.x + 22.0, card.y, 108.0, card.h), 11.5, TextWeight::Medium, white, TextAlign::Left);
                        c.draw_text(&format!("{minutes}m"), RectF::new(card.right() - 46.0, card.y, 36.0, card.h), 11.5, TextWeight::SemiBold, muted, TextAlign::Right);
                        hits.push(Hit { rect: card, action: AppAction::IslandTimerReset(minutes * 60) });
                        py += card_h + gap_y;
                    }
                }
                "shelf" => {
                    let phone_hint = self
                        .lan_phone_url
                        .as_ref()
                        .map(|u| format!("手机浏览器传文件：{u}"))
                        .unwrap_or_else(|| "手机传文件：请连接局域网 Wi-Fi".into());
                    if self.shelf_files.is_empty() {
                        let drop_r = RectF::new(body.x + 4.0, body.y + 4.0, body.w - 8.0, body.h - 32.0);
                        c.stroke_rounded_rect(drop_r, 14.0, Color::rgba(1.0, 1.0, 1.0, 0.24), 1.2);
                        c.draw_text(
                            "将任意文件拖放到此处暂存\n点击文件即可拖出到微信 / QQ / 桌面",
                            drop_r,
                            12.0,
                            TextWeight::Medium,
                            muted,
                            TextAlign::Center,
                        );
                        c.draw_text(
                            &phone_hint,
                            RectF::new(body.x + 4.0, body.bottom() - 22.0, body.w - 8.0, 20.0),
                            11.0,
                            TextWeight::Medium,
                            moon.with_alpha(0.85),
                            TextAlign::Center,
                        );
                    } else if let Some(path) = self.lan_send_path.as_ref() {
                        // Modal peer picker: only register overlay hits so clicks never leak to underlying shelf rows.
                        let panel = RectF::new(
                            body.x + 8.0,
                            body.y + 4.0,
                            body.w - 16.0,
                            (self.lan_peers.len().clamp(1, 3) as f32 * 32.0 + 38.0).min(body.h - 8.0),
                        );
                        c.fill_rounded_rect(panel, 14.0, Color::rgb_u8(22, 27, 38, 0.98));
                        c.stroke_rounded_rect(panel, 14.0, Color::rgba(1.0, 1.0, 1.0, 0.14), 1.0);
                        c.draw_text("选择附近设备", RectF::new(panel.x + 12.0, panel.y + 5.0, panel.w - 72.0, 24.0), 12.0, TextWeight::SemiBold, white, TextAlign::Left);
                        let cancel = RectF::new(panel.right() - 56.0, panel.y + 6.0, 48.0, 22.0);
                        draw_pill_button(c, cancel, "取消", false, hover_pos.is_some_and(|(hx, hy)| cancel.contains(hx, hy)), &Theme::DARK);
                        hits.push(Hit { rect: cancel, action: AppAction::IslandLanSendClose });
                        if self.lan_peers.is_empty() {
                            c.draw_text("正在搜索局域网设备…", RectF::new(panel.x + 12.0, panel.y + 32.0, panel.w - 24.0, 26.0), 11.0, TextWeight::Normal, muted, TextAlign::Left);
                        } else {
                            for (i, peer) in self.lan_peers.iter().take(3).enumerate() {
                                let r = RectF::new(panel.x + 8.0, panel.y + 32.0 + i as f32 * 32.0, panel.w - 16.0, 28.0);
                                c.fill_rounded_rect(r, 9.0, Color::rgba(1.0, 1.0, 1.0, 0.08));
                                c.draw_text(&peer.name, r.inset(10.0, 0.0), 11.5, TextWeight::Medium, white, TextAlign::Left);
                                hits.push(Hit { rect: r, action: AppAction::IslandLanSend { path: path.clone(), addr: peer.addr } });
                            }
                        }
                    } else {
                        for (idx, path) in self.shelf_files.iter().take(4).enumerate() {
                            let row = RectF::new(body.x, body.y + idx as f32 * 30.0, body.w - 126.0, 26.0);
                            let send = RectF::new(body.right() - 122.0, row.y, 72.0, 26.0);
                            let del = RectF::new(body.right() - 46.0, row.y, 44.0, 26.0);
                            let name = Path::new(path)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or(path);
                            c.fill_rounded_rect(row, 8.0, Color::rgba(1.0, 1.0, 1.0, 0.10));
                            c.draw_text(
                                &format!("📄 {name}（按住拖出）"),
                                row.inset(8.0, 0.0),
                                11.5,
                                TextWeight::Medium,
                                white,
                                TextAlign::Left,
                            );
                            c.fill_rounded_rect(send, 8.0, Color::rgb_u8(35, 104, 190, 0.75));
                            c.draw_text("发送到…", send, 10.5, TextWeight::Medium, white, TextAlign::Center);
                            hits.push(Hit { rect: send, action: AppAction::IslandLanSendMenu(path.clone()) });
                            c.fill_rounded_rect(del, 8.0, theme.danger.with_alpha(0.28));
                            c.draw_text("移除", del, 11.0, TextWeight::Medium, white, TextAlign::Center);
                            hits.push(Hit {
                                rect: row,
                                action: AppAction::IslandShelfDragOut(path.clone()),
                            });
                            hits.push(Hit {
                                rect: del,
                                action: AppAction::IslandShelfRemove(idx),
                            });
                        }
                        c.draw_text(
                            &phone_hint,
                            RectF::new(body.x, body.bottom() - 22.0, body.w - 76.0, 22.0),
                            10.5,
                            TextWeight::Medium,
                            moon.with_alpha(0.8),
                            TextAlign::Left,
                        );
                        let clr = RectF::new(body.right() - 68.0, body.bottom() - 22.0, 68.0, 22.0);
                        draw_pill_button(c, clr, "清空暂存", false, hover_pos.is_some_and(|(hx, hy)| clr.contains(hx, hy)), &Theme::DARK);
                        hits.push(Hit { rect: clr, action: AppAction::IslandShelfClear });
                    }
                }
                "notif" => {
                    let selected = notif_selected.and_then(|id| {
                        snap.notifications.iter().find(|n| n.id == id)
                    });
                    if let Some(n) = selected {
                        let back_btn = RectF::new(body.x, body.y, 56.0, 22.0);
                        let back_hov =
                            hover_pos.is_some_and(|(hx, hy)| back_btn.contains(hx, hy));
                        draw_pill_button(c, back_btn, "‹ 返回", false, back_hov, &Theme::DARK);
                        hits.push(Hit {
                            rect: back_btn,
                            action: AppAction::NotifCloseDetail,
                        });
                        c.draw_text_ex(
                            &n.app_name,
                            RectF::new(body.x + 64.0, body.y, body.w - 160.0, 22.0),
                            11.5,
                            TextWeight::Medium,
                            muted,
                            TextAlign::Left,
                            false,
                            true,
                        );
                        c.draw_text_ex(
                            &format_notif_time(n.timestamp_sec),
                            RectF::new(body.right() - 92.0, body.y, 92.0, 22.0),
                            11.0,
                            TextWeight::Normal,
                            muted,
                            TextAlign::Right,
                            false,
                            true,
                        );
                        c.draw_text_ex(
                            &n.title,
                            RectF::new(body.x, body.y + 30.0, body.w, 22.0),
                            14.0,
                            TextWeight::SemiBold,
                            white,
                            TextAlign::Left,
                            false,
                            true,
                        );
                        if !n.body.is_empty() {
                            c.draw_text_ex(
                                &n.body,
                                RectF::new(body.x, body.y + 56.0, body.w, body.h - 90.0),
                                12.0,
                                TextWeight::Normal,
                                Color::rgba(0.92, 0.94, 0.99, 0.86),
                                TextAlign::Left,
                                true,
                                false,
                            );
                        }
                        let del_btn = RectF::new(body.x, body.bottom() - 26.0, 62.0, 24.0);
                        let open_btn =
                            RectF::new(body.right() - 88.0, body.bottom() - 26.0, 88.0, 24.0);
                        let del_hov =
                            hover_pos.is_some_and(|(hx, hy)| del_btn.contains(hx, hy));
                        let open_hov =
                            hover_pos.is_some_and(|(hx, hy)| open_btn.contains(hx, hy));
                        draw_pill_button(c, del_btn, "删除", false, del_hov, &Theme::DARK);
                        draw_pill_button(c, open_btn, "打开", true, open_hov, &Theme::DARK);
                        hits.push(Hit {
                            rect: del_btn,
                            action: AppAction::NotifDismiss(n.id),
                        });
                        hits.push(Hit {
                            rect: open_btn,
                            action: AppAction::NotifOpen(n.id),
                        });
                    } else {
                        let hdr = RectF::new(body.x, body.y, body.w, 24.0);
                        let priv_str = match (st.cam_in_use, st.mic_in_use) {
                            (true, true) => "摄像头 & 麦克风使用中",
                            (true, false) => "摄像头使用中",
                            (false, true) => "麦克风使用中",
                            _ => "隐私传感器空闲",
                        };
                        c.draw_text(priv_str, hdr, 11.5, TextWeight::Medium, muted, TextAlign::Left);
                        let clr_btn = RectF::new(body.right() - 134.0, body.y, 50.0, 22.0);
                        let dnd_btn = RectF::new(body.right() - 78.0, body.y, 78.0, 22.0);
                        if !snap.notifications.is_empty() {
                            draw_pill_button(c, clr_btn, "清空", false, false, &Theme::DARK);
                            hits.push(Hit { rect: clr_btn, action: AppAction::NotifClearAll });
                        }
                        draw_pill_button(c, dnd_btn, if st.dnd { "勿扰已开" } else { "开启勿扰" }, st.dnd, false, &Theme::DARK);
                        hits.push(Hit { rect: dnd_btn, action: AppAction::ToggleDnd });

                        if snap.notifications.is_empty() {
                            c.draw_text(
                                "暂无新系统通知",
                                RectF::new(body.x, body.y + 42.0, body.w, 40.0),
                                13.0,
                                TextWeight::Normal,
                                muted,
                                TextAlign::Center,
                            );
                        } else {
                            let list_top = body.y + 30.0;
                            for (idx, n) in snap
                                .notifications
                                .iter()
                                .skip(notif_scroll_row)
                                .take(3)
                                .enumerate()
                            {
                                let row = RectF::new(body.x, list_top + idx as f32 * 40.0, body.w, 36.0);
                                let hov = hover_pos
                                    .is_some_and(|(hx, hy)| row.contains(hx, hy));
                                c.fill_rounded_rect(
                                    row,
                                    9.0,
                                    Color::rgba(1.0, 1.0, 1.0, if hov { 0.14 } else { 0.07 }),
                                );
                                c.draw_text_ex(
                                    &format!("{} · {}", n.app_name, n.title),
                                    RectF::new(row.x + 10.0, row.y + 2.0, row.w - 44.0, 16.0),
                                    11.4,
                                    TextWeight::SemiBold,
                                    white,
                                    TextAlign::Left,
                                    false,
                                    true,
                                );
                                if !n.body.is_empty() {
                                    c.draw_text_ex(
                                        &n.body,
                                        RectF::new(row.x + 10.0, row.y + 18.0, row.w - 44.0, 16.0),
                                        10.6,
                                        TextWeight::Normal,
                                        muted,
                                        TextAlign::Left,
                                        false,
                                        true,
                                    );
                                }
                                let xb = RectF::new(row.right() - 24.0, row.cy() - 9.0, 18.0, 18.0);
                                c.fill_circle(xb.cx(), xb.cy(), 8.0, Color::rgba(1.0, 1.0, 1.0, 0.14));
                                c.draw_text("×", xb, 11.0, TextWeight::Bold, white, TextAlign::Center);
                                hits.push(Hit {
                                    rect: RectF::new(row.x, row.y, row.w - 32.0, row.h),
                                    action: AppAction::NotifSelect(n.id),
                                });
                                hits.push(Hit { rect: xb.inset(-3.0, -3.0), action: AppAction::NotifDismiss(n.id) });
                            }
                        }
                    }
                }
                "weather" => {
                    let w = &snap.weather;
                    let left_w = 210.0;
                    let col_gap = 18.0;
                    let div_x = body.x + left_w + col_gap * 0.5;
                    if !w.loaded {
                        c.draw_text(
                            if w.error.is_empty() { "正在获取天气数据…" } else { "天气暂不可用，请点击刷新" },
                            RectF::new(body.x, body.y + 36.0, body.w, 30.0),
                            13.0,
                            TextWeight::Medium,
                            muted,
                            TextAlign::Center,
                        );
                        let rb = RectF::new(body.cx() - 48.0, body.y + 78.0, 96.0, 28.0);
                        draw_pill_button(c, rb, "刷新天气", true, hover_pos.is_some_and(|(hx, hy)| rb.contains(hx, hy)), &Theme::DARK);
                        if allow_hits {
                            hits.push(Hit { rect: rb, action: AppAction::RefreshWeather });
                        }
                    } else {
                        let icon = moonisle_win32::weather::wmo_icon_name(w.wmo_code, w.is_day);
                        let icon_col = if w.wmo_code == 0 && w.is_day {
                            Color::rgb_u8(255, 214, 10, 1.0)
                        } else {
                            Color::rgb_u8(130, 195, 255, 1.0)
                        };
                        c.draw_text(
                            if w.city.is_empty() { "当地" } else { &w.city },
                            RectF::new(body.x, body.y + 6.0, left_w - 60.0, 22.0),
                            14.5,
                            TextWeight::SemiBold,
                            white,
                            TextAlign::Left,
                        );
                        let ref_btn = RectF::new(body.x + left_w - 50.0, body.y + 6.0, 50.0, 22.0);
                        draw_pill_button(c, ref_btn, "刷新", false, hover_pos.is_some_and(|(hx, hy)| ref_btn.contains(hx, hy)), &Theme::DARK);
                        if allow_hits {
                            hits.push(Hit { rect: ref_btn, action: AppAction::RefreshWeather });
                        }
                        c.draw_phosphor_icon(
                            icon,
                            RectF::new(body.x, body.y + 38.0, 40.0, 40.0),
                            icon_col,
                            PhosphorWeight::Regular,
                        );
                        c.draw_text(
                            &format!("{:.0}°", w.temp_c.round()),
                            RectF::new(body.x + 48.0, body.y + 32.0, 96.0, 48.0),
                            36.0,
                            TextWeight::Bold,
                            white,
                            TextAlign::Left,
                        );
                        c.draw_text(
                            &w.condition,
                            RectF::new(body.x, body.y + 84.0, left_w, 20.0),
                            12.5,
                            TextWeight::Medium,
                            white.with_alpha(0.88),
                            TextAlign::Left,
                        );
                        c.draw_text(
                            &format!("体感 {:.0}° · 湿度 {}% · 风 {:.0}km/h", w.feels_like_c.round(), w.humidity, w.wind_kmh),
                            RectF::new(body.x, body.y + 108.0, left_w, 18.0),
                            10.6,
                            TextWeight::Normal,
                            muted,
                            TextAlign::Left,
                        );
                        c.draw_text(
                            &format!("今日 {:.0}° / {:.0}°", w.low_c.round(), w.high_c.round()),
                            RectF::new(body.x, body.y + 128.0, left_w, 18.0),
                            11.0,
                            TextWeight::Medium,
                            Color::rgb_u8(130, 195, 255, 0.9),
                            TextAlign::Left,
                        );

                        c.draw_line(div_x, body.y + 6.0, div_x, body.bottom() - 6.0, Color::rgba(1.0, 1.0, 1.0, 0.12), 1.0);
                        let rx = div_x + col_gap * 0.5 + 4.0;
                        let rw = (body.right() - rx).max(120.0);
                        for (i, d) in w.daily.iter().take(5).enumerate() {
                            let row = RectF::new(rx, body.y + 6.0 + i as f32 * 28.0, rw, 25.0);
                            c.draw_text(&d.label, RectF::new(row.x, row.y, 44.0, row.h), 11.5, TextWeight::Medium, white, TextAlign::Left);
                            c.draw_phosphor_icon(
                                moonisle_win32::weather::wmo_icon_name(d.wmo_code, true),
                                RectF::new(row.x + 48.0, row.cy() - 7.5, 15.0, 15.0),
                                white.with_alpha(0.9),
                                PhosphorWeight::Regular,
                            );
                            if d.rain_pct >= 20 {
                                c.draw_text(
                                    &format!("{}%", d.rain_pct),
                                    RectF::new(row.x + 68.0, row.y, 38.0, row.h),
                                    10.2,
                                    TextWeight::Medium,
                                    Color::rgb_u8(90, 185, 255, 0.9),
                                    TextAlign::Left,
                                );
                            }
                            c.draw_text(
                                &format!("{:.0}° / {:.0}°", d.low_c.round(), d.high_c.round()),
                                RectF::new(row.right() - 88.0, row.y, 88.0, row.h),
                                11.5,
                                TextWeight::SemiBold,
                                white.with_alpha(0.92),
                                TextAlign::Right,
                            );
                        }
                    }
                }
                "bt" => {
                    c.draw_text(
                        &format!("已连接设备 · 常驻最多 {} 台", cfg.bluetooth.max_resident.clamp(1, 4)),
                        RectF::new(body.x, body.y, body.w - 110.0, 24.0),
                        11.8,
                        TextWeight::Medium,
                        muted,
                        TextAlign::Left,
                    );
                    let max_btn = RectF::new(body.right() - 92.0, body.y, 92.0, 22.0);
                    draw_pill_button(
                        c,
                        max_btn,
                        &format!("常驻上限: {}", cfg.bluetooth.max_resident.clamp(1, 4)),
                        false,
                        hover_pos.is_some_and(|(hx, hy)| max_btn.contains(hx, hy)),
                        &Theme::DARK,
                    );
                    if allow_hits {
                        hits.push(Hit { rect: max_btn, action: AppAction::CycleBtMaxResident });
                    }
                    if snap.bluetooth_devices.is_empty() {
                        c.draw_text(
                            "暂无已连接的蓝牙外设（耳机 / 鼠标 / 键盘）",
                            RectF::new(body.x, body.y + 52.0, body.w, 34.0),
                            12.5,
                            TextWeight::Medium,
                            muted,
                            TextAlign::Center,
                        );
                    } else {
                        for (idx, dev) in snap.bluetooth_devices.iter().take(4).enumerate() {
                            let row = RectF::new(body.x, body.y + 30.0 + idx as f32 * 34.0, body.w, 30.0);
                            c.fill_rounded_rect(row, 9.0, Color::rgba(1.0, 1.0, 1.0, 0.07));
                            let col = dev.battery.map(bt_battery_color).unwrap_or(muted);
                            let rc = row.x + 17.0;
                            if let Some(p) = dev.battery {
                                c.draw_arc_ring(rc, row.cy(), 9.5, 2.0, p as f32 / 100.0, Color::rgba(1.0, 1.0, 1.0, 0.16), col);
                            } else {
                                c.stroke_circle(rc, row.cy(), 9.5, Color::rgba(1.0, 1.0, 1.0, 0.22), 1.4);
                            }
                            c.draw_phosphor_icon(bt_kind_icon(dev.kind), RectF::new(rc - 5.2, row.cy() - 5.2, 10.4, 10.4), white, PhosphorWeight::Regular);
                            c.draw_text_ex(
                                &dev.name,
                                RectF::new(row.x + 34.0, row.y, (row.w - 196.0).max(80.0), row.h),
                                11.8,
                                TextWeight::Medium,
                                white,
                                TextAlign::Left,
                                false,
                                true,
                            );
                            let pct_txt = match (dev.battery, dev.charging) {
                                (Some(p), Some(true)) => format!("{p}% 充电"),
                                (Some(p), _) => format!("{p}%"),
                                (None, _) => "已连接".into(),
                            };
                            c.draw_text(&pct_txt, RectF::new(row.right() - 156.0, row.y, 68.0, row.h), 11.5, TextWeight::SemiBold, col, TextAlign::Right);
                            let pinned = cfg.bluetooth.pinned_ids.iter().any(|p| p == &dev.id);
                            let pin_r = RectF::new(row.right() - 78.0, row.cy() - 11.0, 70.0, 22.0);
                            draw_pill_button(
                                c,
                                pin_r,
                                if pinned { "已固定" } else { "固定常驻" },
                                pinned,
                                hover_pos.is_some_and(|(hx, hy)| pin_r.contains(hx, hy)),
                                &Theme::DARK,
                            );
                            if allow_hits {
                                hits.push(Hit { rect: pin_r, action: AppAction::BtTogglePin(dev.id.clone()) });
                            }
                        }
                    }
                }
                "windows" => {
                    let hdr_r = RectF::new(body.x, body.y + 2.0, body.w, 24.0);
                    c.draw_text(
                        &format!("已收纳窗口 ({minimized_total})"),
                        RectF::new(hdr_r.x + 2.0, hdr_r.y, 180.0, hdr_r.h),
                        12.0,
                        TextWeight::SemiBold,
                        white,
                        TextAlign::Left,
                    );
                    if minimized_total >= 2 {
                        let restore_all_r = RectF::new(hdr_r.right() - 78.0, hdr_r.y + 1.0, 78.0, 22.0);
                        let hov = hover_pos.is_some_and(|(hx, hy)| restore_all_r.contains(hx, hy));
                        c.fill_rounded_rect(
                            restore_all_r,
                            11.0,
                            Color::rgba(0.04, 0.52, 1.0, if hov { 0.92 } else { 0.72 }),
                        );
                        c.draw_text(
                            "全部还原",
                            restore_all_r,
                            10.6,
                            TextWeight::SemiBold,
                            white,
                            TextAlign::Center,
                        );
                        if allow_hits {
                            hits.push(Hit {
                                rect: restore_all_r,
                                action: AppAction::RestoreAllMinimizedWindows,
                            });
                        }
                    }
                    if minimized_items.is_empty() {
                        c.draw_text(
                            "暂无已收纳的窗口",
                            RectF::new(body.x, body.y + 52.0, body.w, 24.0),
                            12.0,
                            TextWeight::Normal,
                            muted,
                            TextAlign::Center,
                        );
                    } else {
                        let cols = 2;
                        let gap = 8.0;
                        let cw = (body.w - gap) / cols as f32;
                        let ch = 36.0;
                        for (idx, (entry, icon_opt)) in minimized_items.iter().enumerate() {
                            let row = idx / cols;
                            let col = idx % cols;
                            let card = RectF::new(
                                body.x + col as f32 * (cw + gap),
                                body.y + 30.0 + row as f32 * (ch + gap),
                                cw,
                                ch,
                            );
                            let close_r = RectF::new(card.right() - 26.0, card.cy() - 10.0, 20.0, 20.0);
                            let hov_close = hover_pos.is_some_and(|(hx, hy)| close_r.contains(hx, hy));
                            let hov_card = !hov_close && hover_pos.is_some_and(|(hx, hy)| card.contains(hx, hy));
                            c.fill_rounded_rect(
                                card,
                                10.0,
                                Color::rgba(1.0, 1.0, 1.0, if hov_card { 0.16 } else { 0.08 }),
                            );
                            if hov_card {
                                c.stroke_rounded_rect(card, 10.0, Color::rgba(1.0, 1.0, 1.0, 0.24), 1.0);
                            }
                            let icon_r = RectF::new(card.x + 8.0, card.cy() - 10.0, 20.0, 20.0);
                            if let Some(bmp) = icon_opt {
                                c.fill_rounded_bitmap_cover(icon_r, 4.5, bmp);
                            } else {
                                c.draw_phosphor_icon("app-window", icon_r, muted, PhosphorWeight::Regular);
                            }
                            c.draw_text_ex(
                                &entry.title,
                                RectF::new(icon_r.right() + 7.0, card.y + 3.0, (close_r.x - icon_r.right() - 10.0).max(40.0), 16.0),
                                11.4,
                                TextWeight::SemiBold,
                                white,
                                TextAlign::Left,
                                false,
                                true,
                            );
                            c.draw_text_ex(
                                &entry.app_name,
                                RectF::new(icon_r.right() + 7.0, card.y + 18.0, (close_r.x - icon_r.right() - 10.0).max(40.0), 14.0),
                                9.8,
                                TextWeight::Normal,
                                muted,
                                TextAlign::Left,
                                false,
                                true,
                            );
                            if hov_close {
                                c.fill_circle(close_r.cx(), close_r.cy(), 9.0, Color::rgba(1.0, 0.27, 0.23, 0.85));
                            }
                            c.draw_phosphor_icon(
                                "x",
                                close_r.inset(5.0, 5.0),
                                if hov_close { white } else { Color::rgba(1.0, 1.0, 1.0, 0.45) },
                                PhosphorWeight::Regular,
                            );
                            if allow_hits {
                                hits.push(Hit {
                                    rect: close_r,
                                    action: AppAction::CloseMinimizedWindow(entry.hwnd),
                                });
                                hits.push(Hit {
                                    rect: RectF::new(card.x, card.y, (close_r.x - card.x).max(20.0), card.h),
                                    action: AppAction::RestoreMinimizedWindow(entry.hwnd),
                                });
                            }
                        }
                    }
                }
                "agent" => {
                    c.draw_text(
                        "Agent CLI / TUI 一键启动",
                        RectF::new(body.x, body.y, 200.0, 24.0),
                        12.0,
                        TextWeight::SemiBold,
                        white,
                        TextAlign::Left,
                    );
                    let set_btn = RectF::new(body.right() - 56.0, body.y, 56.0, 22.0);
                    let dir_btn = RectF::new(set_btn.x - 82.0, body.y, 76.0, 22.0);
                    let scan_btn = RectF::new(dir_btn.x - 82.0, body.y, 76.0, 22.0);
                    for (r, lbl, act) in [
                        (scan_btn, "扫描本机", AppAction::AgentCliScan),
                        (dir_btn, "工作目录", AppAction::AgentCliPickWorkdir),
                        (set_btn, "配置", AppAction::OpenSettings),
                    ] {
                        draw_pill_button(c, r, lbl, false, hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy)), &Theme::DARK);
                        if allow_hits {
                            hits.push(Hit { rect: r, action: act });
                        }
                    }
                    let items: Vec<_> = cfg
                        .agent_cli
                        .items
                        .iter()
                        .filter(|i| i.enabled && i.detected)
                        .take(6)
                        .collect();
                    if items.is_empty() {
                        c.draw_text(
                            "未检测到已启用的 Agent CLI（opencode / codex / claude）\n请点击上方「扫描本机」",
                            RectF::new(body.x, body.y + 42.0, body.w, 60.0),
                            12.0,
                            TextWeight::Medium,
                            muted,
                            TextAlign::Center,
                        );
                    } else {
                        let cols = 3;
                        let gap = 8.0;
                        let cw = (body.w - gap * 2.0) / 3.0;
                        let ch = 48.0;
                        for (idx, item) in items.iter().enumerate() {
                            let r_idx = idx / cols;
                            let c_idx = idx % cols;
                            let card = RectF::new(
                                body.x + c_idx as f32 * (cw + gap),
                                body.y + 32.0 + r_idx as f32 * (ch + gap),
                                cw,
                                ch,
                            );
                            let hov = hover_pos.is_some_and(|(hx, hy)| card.contains(hx, hy));
                            let is_def = item.id == cfg.agent_cli.default_id;
                            let accent = parse_hex_color(&item.accent, Color::rgb_u8(48, 209, 88, 1.0));
                            c.fill_rounded_rect(
                                card,
                                12.0,
                                Color::rgba(1.0, 1.0, 1.0, if hov { 0.16 } else { 0.08 }),
                            );
                            if is_def || hov {
                                c.stroke_rounded_rect(card, 12.0, accent.with_alpha(if hov { 0.85 } else { 0.45 }), 1.0);
                            }
                            c.fill_circle(card.x + 14.0, card.y + 18.0, 4.0, accent);
                            c.draw_text_ex(
                                &item.name,
                                RectF::new(card.x + 24.0, card.y + 7.0, card.w - 32.0, 20.0),
                                12.5,
                                TextWeight::SemiBold,
                                white,
                                TextAlign::Left,
                                false,
                                true,
                            );
                            c.draw_text(
                                if is_def { "默认 · 点击打开" } else { "点击打开 TUI" },
                                RectF::new(card.x + 24.0, card.y + 26.0, card.w - 32.0, 16.0),
                                10.2,
                                TextWeight::Normal,
                                muted,
                                TextAlign::Left,
                            );
                            if allow_hits {
                                hits.push(Hit {
                                    rect: card,
                                    action: AppAction::AgentCliLaunch(item.id.clone()),
                                });
                            }
                        }
                    }
                    let wd_hint = if cfg.agent_cli.default_workdir.is_empty() {
                        "工作目录：用户主目录".to_string()
                    } else {
                        format!("工作目录：{}", cfg.agent_cli.default_workdir)
                    };
                    c.draw_text_ex(
                        &wd_hint,
                        RectF::new(body.x, body.bottom() - 18.0, body.w, 16.0),
                        10.2,
                        TextWeight::Normal,
                        Color::rgba(1.0, 1.0, 1.0, 0.46),
                        TextAlign::Left,
                        false,
                        true,
                    );
                }
                _ => {
                    // Quick actions 3x3 grid
                    let default_cli_label = cfg
                        .agent_cli
                        .items
                        .iter()
                        .find(|i| i.id == cfg.agent_cli.default_id && i.detected)
                        .or_else(|| cfg.agent_cli.items.iter().find(|i| i.enabled && i.detected))
                        .map(|i| i.name.clone())
                        .unwrap_or_else(|| "Agent CLI".into());
                    let actions_grid: &[(&str, bool, AppAction)] = &[
                        ("启动台", false, AppAction::ToggleLaunchpad),
                        (&default_cli_label, false, AppAction::AgentCliLaunchDefault),
                        ("偏好设置", false, AppAction::OpenSettings),
                        ("屏幕常亮", st.keep_awake, AppAction::ToggleKeepAwake),
                        ("护眼夜览", st.night_shift, AppAction::ToggleNightShift),
                        ("勿扰模式", st.dnd, AppAction::ToggleDnd),
                        ("桌面图标", st.desktop_icons_visible, AppAction::ToggleDesktopIcons),
                        ("切换深浅", st.dark_mode, AppAction::ToggleDarkMode),
                        ("锁定屏幕", false, AppAction::PowerAction("lock")),
                    ];
                    let cols = 3;
                    let gap = 8.0;
                    let cw = (body.w - gap * 2.0) / 3.0;
                    let ch = 36.0;
                    let dark_t = Theme::DARK;
                    for (idx, (lbl, act_on, action)) in actions_grid.iter().enumerate() {
                        let r = idx / cols;
                        let col = idx % cols;
                        let rect = RectF::new(
                            body.x + col as f32 * (cw + gap),
                            body.y + 8.0 + r as f32 * (ch + gap),
                            cw,
                            ch,
                        );
                        let hov = hover_pos.is_some_and(|(x, y)| rect.contains(x, y));
                        draw_pill_button(c, rect, lbl, *act_on, hov, &dark_t);
                        if allow_hits {
                            hits.push(Hit {
                                rect,
                                action: action.clone(),
                            });
                        }
                    }
                }
            }
            };

            // Outgoing tab fades & shrinks in place ("旧页面原地变淡、像退到水面下")
            if let Some(ref old_id) = prev_tab_id {
                if tab_trans < 0.50 {
                    let out_t = (1.0 - tab_trans / 0.50).clamp(0.0, 1.0);
                    let mut dummy_hits = Vec::new();
                    c.with_opacity_transform(
                        body,
                        content_alpha * out_t * out_t,
                        0.0,
                        0.0,
                        0.97 + 0.03 * out_t,
                        (body.cx(), body.cy()),
                        |c| draw_tab_body(old_id, c, false, &mut dummy_hits),
                    );
                }
            }

            // Incoming active tab gently slides in from click direction + rises from mist
            let in_alpha = content_alpha * ((tab_trans - 0.06) / 0.94).clamp(0.0, 1.0);
            let in_dx = (1.0 - tab_trans) * 16.0 * tab_slide_dir;
            let in_scale = content_scale * (0.97 + 0.03 * tab_trans);
            let mut fade_hits = Vec::new();
            let active_hits = if allow_expanded_hits {
                &mut hits
            } else {
                &mut fade_hits
            };
            c.with_opacity_transform(
                body,
                in_alpha,
                in_dx,
                content_dy,
                in_scale,
                (body.cx(), body.cy()),
                |c| draw_tab_body(&active_tab, c, allow_expanded_hits, active_hits),
            );
            c.pop_clip();
        });

        self.hits = hits;
        self.tab_hits = tab_hits;
        self.launchpad_ui_hits = lp_ui_hits;
        self.dirty = false;
    }
}

fn format_notif_time(ts: i64) -> String {
    let diff = (chrono::Local::now().timestamp() - ts).max(0);
    if diff < 60 {
        "刚刚".into()
    } else if diff < 3600 {
        format!("{} 分钟前", diff / 60)
    } else if diff < 86_400 {
        format!("{} 小时前", diff / 3600)
    } else {
        use chrono::TimeZone;
        chrono::Local
            .timestamp_opt(ts, 0)
            .single()
            .map(|t| t.format("%m-%d %H:%M").to_string())
            .unwrap_or_default()
    }
}
