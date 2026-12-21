use crate::actions::AppAction;
use moonisle_core::config::MacDeskConfig;
use moonisle_core::dock_metrics::Spring;
use moonisle_core::island_model::{get_visible_tabs, is_island_visible, resolve_activities, resolve_compact_slot, ActivityKind};
use moonisle_core::state::{AppSnapshot, IslandRuntimeState, MediaState};
use moonisle_gfx::canvas::{GlassCanvas, PhosphorWeight, RectF};
use moonisle_gfx::device::{GpuDevice, TextAlign, TextWeight};
use moonisle_gfx::surface::{ComposedWindow, MouseButton, WindowEvent, WindowSpec};
use moonisle_gfx::theme::{Color, Theme};
use moonisle_gfx::widgets_ui::draw_pill_button;
use moonisle_win32::finder_watch::{finder_bar_snapshot, take_finder_bar_changed};
use moonisle_core::launchpad::{filter_apps, order_apps, AppEntry, eval_calc};
use moonisle_win32::app_index;
use moonisle_win32::icons::IconCache;
use moonisle_win32::lan_share::LanDevice;
use std::path::{Path, PathBuf};
use std::time::Instant;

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
    pub kind: BannerKind,
    pub expires_at: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BannerKind { Volume, Brightness, Charging, LowBattery, TimerDone }

/// True 180Hz Spring-Morphing Dynamic Island (Split / Below / Notch) with:
/// Media Player, Pomodoro Focus Timer, Notifications + Mic/Cam Privacy, File Shelf (drag-in & OLE drag-out),
/// 3x3 Quick Actions Grid, and transient Volume/Brightness OSD takeover!
pub struct DynamicIslandView {
    pub win: ComposedWindow,
    screen_w: i32,
    w_spring: Spring,
    h_spring: Spring,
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
    bubble_spring: Spring,
    secondary_activity: Option<moonisle_core::island_model::CompactSlot>,
    manual_override: Option<ActivityKind>,
    activity_signature: Vec<ActivityKind>,
    pub launchpad_open: bool,
    launchpad_query: String,
    launchpad_selected: usize,
    launchpad_apps: Vec<AppEntry>,
    launchpad_files: Vec<AppEntry>,
    launchpad_prev_expanded: bool,
    launchpad_prev_tab: String,
    launchpad_opened_at: Instant,
    launchpad_last_scan: Option<Instant>,
    launchpad_page: usize,
    launchpad_total_pages: usize,
    launchpad_hits: Vec<(RectF, String)>,
    launchpad_icon_cache: IconCache,
    satellite_rect: RectF,
    pub lan_peers: Vec<LanDevice>,
    pub lan_phone_url: Option<String>,
    pub lan_offer: Option<LanIncomingOffer>,
    pub lan_progress: Option<(u64, u64, u64)>,
    pub lan_completed: Option<(Option<PathBuf>, Instant)>,
    pub lan_failed_until: Option<Instant>,
    pub lan_send_path: Option<String>,
    hits: Vec<Hit>,
    tab_hits: Vec<(RectF, String)>,
    hover_pos: Option<(f32, f32)>,
    pub dirty: bool,
}

impl DynamicIslandView {
    const WIN_W: i32 = 880;
    const WIN_H_COMPACT: i32 = 64;
    const WIN_H_EXPANDED: i32 = 256;
    const WIN_H_EXPANDED_TALL: i32 = 348;

    pub fn new(screen_w: i32) -> anyhow::Result<Self> {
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
        Ok(Self {
            win,
            screen_w,
            w_spring: Spring::new(77.0, 180.0, 16.0),
            h_spring: Spring::new(30.0, 180.0, 16.0),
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
            bubble_spring: Spring::new(0.0, 180.0, 16.0),
            secondary_activity: None,
            manual_override: None,
            activity_signature: Vec::new(),
            launchpad_open: false,
            launchpad_query: String::new(),
            launchpad_selected: 0,
            launchpad_apps: Vec::new(),
            launchpad_files: Vec::new(),
            launchpad_prev_expanded: false,
            launchpad_prev_tab: "media".into(),
            launchpad_opened_at: Instant::now(),
            launchpad_last_scan: None,
            launchpad_page: 0,
            launchpad_total_pages: 1,
            launchpad_hits: Vec::new(),
            launchpad_icon_cache: IconCache::new(256),
            satellite_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            lan_peers: Vec::new(),
            lan_phone_url: None,
            lan_offer: None,
            lan_progress: None,
            lan_completed: None,
            lan_failed_until: None,
            lan_send_path: None,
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

    pub fn trigger_osd(&mut self, label: &str, pct: u8, muted: bool) {
        self.osd_banner = Some(IslandOsdBanner {
            label: label.to_string(),
            pct,
            muted,
            kind: if label == "亮度" { BannerKind::Brightness } else { BannerKind::Volume },
            expires_at: Instant::now() + std::time::Duration::from_millis(1750),
        });
        self.dirty = true;
    }

    pub fn close_launchpad(&mut self) {
        if !self.launchpad_open {
            return;
        }
        self.launchpad_open = false;
        self.expanded = self.launchpad_prev_expanded;
        self.active_tab = self.launchpad_prev_tab.clone();
        self.win.restore_no_activate();
        self.dirty = true;
    }

    pub fn reload_launchpad_apps(&mut self) {
        self.launchpad_apps = app_index::scan_apps();
        self.launchpad_last_scan = Some(Instant::now());
        self.launchpad_page = 0;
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
        // Reuse recent launchpad scan for 60s to avoid blocking the UI thread on every toggle.
        let need_scan = self
            .launchpad_last_scan
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(60));
        if need_scan {
            self.launchpad_apps = app_index::scan_apps();
            self.launchpad_files = app_index::recent_files();
            self.launchpad_last_scan = Some(Instant::now());
        }
        self.launchpad_query.clear();
        self.launchpad_selected = 0;
        self.launchpad_page = 0;
        self.launchpad_opened_at = Instant::now();
        self.launchpad_open = true;
        self.expanded = false;
        self.win.activate_for_input();
        self.dirty = true;
    }

    pub fn update_global_cursor(&mut self, gx: f32, gy: f32) {
        let scale = self.win.dpi_scale.max(0.5);
        let win_lx = self.win.x as f32 / scale;
        let win_ly = self.win.y as f32 / scale;
        let lx = gx - win_lx;
        let ly = gy - win_ly;
        let inside = self.launchpad_open
            || (self.osd_banner.is_none() && self.satellite_rect.inset(-4.0, -4.0).contains(lx, ly))
            || self.pill_rect.inset(-4.0, -2.0).contains(lx, ly)
            || self.bubble_rect.inset(-4.0, -4.0).contains(lx, ly);
        self.win.set_click_through(!inside);
    }

    pub fn contains_screen_point(&self, gx_phys: i32, gy_phys: i32) -> bool {
        let scale = self.win.dpi_scale.max(0.5);
        let lx = gx_phys as f32 / scale - self.win.x as f32 / scale;
        let ly = gy_phys as f32 / scale - self.win.y as f32 / scale;
        (self.launchpad_open && lx >= 0.0 && lx <= Self::WIN_W as f32 && ly <= 320.0)
            || (self.osd_banner.is_none() && self.satellite_rect.inset(-4.0, -4.0).contains(lx, ly))
            || self.pill_rect.inset(-4.0, -4.0).contains(lx, ly)
            || self.bubble_rect.inset(-4.0, -4.0).contains(lx, ly)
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
                    self.dirty = true;
                }
                WindowEvent::PointerLeave => {
                    self.hover_pos = None;
                    self.dirty = true;
                }
                WindowEvent::PointerDown {
                    x,
                    y,
                    button: MouseButton::Left,
                } => {
                    if self.launchpad_open {
                        if let Some((_, path)) = self.launchpad_hits.iter().find(|(r, _)| r.contains(x, y)) {
                            actions.push(AppAction::LaunchpadLaunch(path.clone()));
                            self.close_launchpad();
                        } else if !self.pill_rect.contains(x, y) {
                            self.close_launchpad();
                        }
                        continue;
                    }
                    if self.satellite_rect.contains(x, y) {
                        self.toggle_launchpad();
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
                    // Tab switch
                    if let Some((_, tid)) = self.tab_hits.iter().find(|(r, _)| r.contains(x, y)) {
                        self.active_tab = tid.clone();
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
                    self.dirty = true;
                }
                WindowEvent::KeyDown { vk } if self.launchpad_open => {
                    match vk {
                        0x1B => self.close_launchpad(),
                        0x08 => { self.launchpad_query.pop(); self.launchpad_selected = 0; self.launchpad_page = 0; }
                        0x25 => self.launchpad_selected = self.launchpad_selected.saturating_sub(1),
                        0x27 => self.launchpad_selected = (self.launchpad_selected + 1).min(self.launchpad_hits.len().saturating_sub(1)),
                        0x26 => self.launchpad_selected = self.launchpad_selected.saturating_sub(8),
                        0x28 => self.launchpad_selected = (self.launchpad_selected + 8).min(self.launchpad_hits.len().saturating_sub(1)),
                        0x0D => {
                            if let Some((_, path)) = self.launchpad_hits.get(self.launchpad_selected) {
                                actions.push(AppAction::LaunchpadLaunch(path.clone()));
                                self.close_launchpad();
                            }
                            // Calculator results remain visible in the search row; no clipboard API is wired here.
                        }
                        _ => {}
                    }
                    self.dirty = true;
                }
                WindowEvent::Deactivated if self.launchpad_open => {
                    self.close_launchpad();
                }
                WindowEvent::Wheel { delta, .. } => {
                    if self.launchpad_open && delta != 0 && self.launchpad_total_pages > 1 {
                        if delta < 0 && self.launchpad_page + 1 < self.launchpad_total_pages {
                            self.launchpad_page += 1;
                            self.launchpad_selected = 0;
                            self.dirty = true;
                        } else if delta > 0 && self.launchpad_page > 0 {
                            self.launchpad_page -= 1;
                            self.launchpad_selected = 0;
                            self.dirty = true;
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
            } else if osd.kind == BannerKind::TimerDone {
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
                self.osd_banner = Some(IslandOsdBanner { label: "充电中".into(), pct: snap.stats.battery_pct, muted: false, kind: BannerKind::Charging, expires_at: Instant::now() + std::time::Duration::from_millis(2500) });
                self.dirty = true;
            } else if !snap.stats.battery_charging && snap.stats.battery_pct <= 10 && !self.low_battery_10_announced {
                self.low_battery_10_announced = true;
                self.low_battery_20_announced = true;
                self.osd_banner = Some(IslandOsdBanner { label: "电量偏低".into(), pct: snap.stats.battery_pct, muted: false, kind: BannerKind::LowBattery, expires_at: Instant::now() + std::time::Duration::from_millis(2500) });
                self.dirty = true;
            } else if !snap.stats.battery_charging && snap.stats.battery_pct <= 20 && !self.low_battery_20_announced {
                self.low_battery_20_announced = true;
                self.osd_banner = Some(IslandOsdBanner { label: "电量偏低".into(), pct: snap.stats.battery_pct, muted: false, kind: BannerKind::LowBattery, expires_at: Instant::now() + std::time::Duration::from_millis(2500) });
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
                    self.osd_banner = Some(IslandOsdBanner { label: "时间到".into(), pct: 100, muted: false, kind: BannerKind::TimerDone, expires_at: Instant::now() + std::time::Duration::from_secs(3) });
                }
            } else {
                self.timer_running = false;
                self.last_timer_tick = Instant::now();
            }
            self.dirty = true;
        } else if !self.timer_running {
            self.last_timer_tick = Instant::now();
        }

        let st = self.runtime_state(cfg, snap);
        if self.launchpad_open && self.launchpad_opened_at.elapsed() < std::time::Duration::from_millis(430) {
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
        let next_secondary = activities.iter().enumerate()
            .find(|(i, _)| *i != primary_index)
            .map(|(_, activity)| activity.clone());
        let compact_timer_tick = !self.expanded && !self.launchpad_open && self.osd_banner.is_none() && !lan_active && slot.slot == "timer";
        // Hide secondary bubble alongside the wide Apple timer capsule so it does not collide with top-bar tray icons.
        let has_secondary = next_secondary.is_some() && !compact_timer_tick;
        if has_secondary { self.secondary_activity = next_secondary; }
        self.bubble_spring.stiffness = 180.0;
        self.bubble_spring.damping = 16.0;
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
        let idle_width = (logical_screen_w * 0.04).clamp(68.0, 112.0);
        let (target_w, target_h) = if self.lan_offer.is_some() {
            (436.0, 214.0)
        } else if self.lan_progress.is_some()
            || self.lan_completed.is_some()
            || self.lan_failed_until.is_some()
        {
            (320.0, 42.0)
        } else if self.osd_banner.is_some() {
            (280.0, 40.0)
        } else if self.expanded {
            (
                436.0,
                if detail_open {
                    330.0
                } else if self.active_tab == "media" {
                    242.0
                } else {
                    214.0
                },
            )
        } else if self.launchpad_open {
            (640.0, 300.0)
        } else if !self.expanded && slot.slot == "timer" {
            // Apple live-activity timer capsule: wide dark pill with minimal left timer icon & right time/controls.
            ((logical_screen_w * 0.36).clamp(480.0, 620.0), 48.0)
        } else {
            (
                if slot.slot == "idle" {
                    idle_width
                } else {
                    slot.width
                },
                30.0,
            )
        };

        let expanding = target_w > self.w_spring.value || target_h > self.h_spring.value;
        let (stiffness, damping) = if expanding { (180.0, 16.0) } else { (180.0, 30.0) };
        self.w_spring.stiffness = stiffness;
        self.w_spring.damping = damping;
        self.h_spring.stiffness = stiffness;
        self.h_spring.damping = damping;
        self.w_spring.set_target(target_w);
        self.h_spring.set_target(target_h);
        if self.w_spring.step(dt) {
            animating = true;
        }
        if self.h_spring.step(dt) {
            animating = true;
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
        let fallback_y = match cfg.island.placement.as_str() {
            "below" => 34,
            "notch" => 0,
            _ => 2,
        };
        let target_y = if finder.visible {
            if self.launchpad_open {
                finder.rect.bottom.max(fallback_y)
            } else {
                finder.rect.top + ((finder.rect.bottom - finder.rect.top) - (30.0 * self.win.dpi_scale) as i32) / 2
            }
        } else { fallback_y };
        let detail_open =
            self.expanded && self.active_tab == "notif" && self.notif_selected.is_some();
        let need_tall = self.expanded || self.h_spring.value > 58.0;
        let target_win_h = if self.lan_offer.is_some() {
            Self::WIN_H_EXPANDED
        } else if self.launchpad_open || self.h_spring.value > 256.0 {
            320
        } else if self.osd_banner.is_some() {
            Self::WIN_H_COMPACT
        } else if detail_open || self.h_spring.value > 248.0 {
            Self::WIN_H_EXPANDED_TALL
        } else if need_tall {
            Self::WIN_H_EXPANDED
        } else {
            Self::WIN_H_COMPACT
        };
        let phys_w = (Self::WIN_W as f32 * self.win.dpi_scale).round() as i32;
        self.win.set_bounds(
            (self.screen_w - phys_w) / 2,
            target_y,
            Self::WIN_W,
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
            .filter(|_| self.osd_banner.is_none() && !compact_timer && self.bubble_spring.value > 0.02);
        let tabs = get_visible_tabs(&cfg.island);
        if !tabs.iter().any(|t| t.id == self.active_tab) {
            if let Some(first) = tabs.first() {
                self.active_tab = first.id.clone();
            }
        }

        let pw = self.w_spring.value.clamp(68.0, 700.0);
        let ph = self.h_spring.value.clamp(28.0, 336.0);
        let px = (Self::WIN_W as f32 - pw) * 0.5;
        let py = 2.0;
        let pill = RectF::new(px, py, pw, ph);
        self.pill_rect = pill;
        let is_expanded = self.expanded
            && self.osd_banner.is_none()
            && self.lan_offer.is_none()
            && self.lan_progress.is_none()
            && self.lan_completed.is_none()
            && self.lan_failed_until.is_none()
            && ph > 90.0;
        let bubble_d = ((self.screen_w as f32 / self.win.dpi_scale.max(0.5)) * 0.02).clamp(32.0, 38.0);
        let bubble_x = pill.right() + 8.0 - bubble_d * (1.0 - self.bubble_spring.value.clamp(0.0, 1.0));
        let bubble_y = if is_expanded {
            pill.y + 8.0
        } else {
            (pill.cy() - bubble_d * 0.5).max(1.0)
        };
        let bubble = RectF::new(bubble_x, bubble_y, bubble_d, bubble_d);
        self.bubble_rect = if secondary.is_some() && self.osd_banner.is_none() { bubble } else { RectF::new(0.0, 0.0, 0.0, 0.0) };
        let sat_x = if secondary.is_some() && self.osd_banner.is_none() { bubble.right() + 7.0 } else { pill.right() + 8.0 };
        let sat_y = if is_expanded {
            pill.y + 10.0
        } else {
            (pill.cy() - 14.0).max(1.0)
        };
        self.satellite_rect = if self.osd_banner.is_some() || compact_timer || self.launchpad_open || lan_banner_active {
            RectF::new(0.0, 0.0, 0.0, 0.0)
        } else {
            RectF::new(sat_x, sat_y, 28.0, 28.0)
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
        let lp_items: Vec<_> = if self.launchpad_open {
            let lp_source = if self.launchpad_query.is_empty() {
                order_apps(&self.launchpad_apps, &cfg.launchpad.pinned, &cfg.launchpad.recent)
            } else {
                filter_apps(&self.launchpad_apps, &self.launchpad_query)
            };
            let page_size = if self.launchpad_query.is_empty() { 16 } else { 12 };
            let total_pages = lp_source.len().div_ceil(page_size).max(1);
            self.launchpad_total_pages = total_pages;
            self.launchpad_page = self.launchpad_page.min(total_pages - 1);
            let skip = if self.launchpad_query.is_empty() { self.launchpad_page * page_size } else { 0 };
            let mut items: Vec<_> = lp_source
                .into_iter()
                .skip(skip)
                .take(page_size)
                .map(|app| {
                    let pinned = cfg.launchpad.pinned.iter().any(|p| p.eq_ignore_ascii_case(&app.path));
                    let bmp = self.launchpad_icon_cache.get_or_extract(&app.path, 48).and_then(|icon| {
                        gpu.get_or_upload_bgra(&format!("launchpad:{}", app.path), icon.width, icon.height, &icon.pixels)
                    });
                    (app.name.clone(), app.path.clone(), pinned, bmp)
                })
                .collect();
            if !self.launchpad_query.is_empty() {
                for file in filter_apps(&self.launchpad_files, &self.launchpad_query)
                    .into_iter()
                    .take(16usize.saturating_sub(items.len()))
                {
                    items.push((format!("{} · 文件", file.name), file.path.clone(), false, None));
                }
            }
            items
        } else {
            Vec::new()
        };
        let lp_hits: Vec<(RectF, String)> = lp_items.iter().enumerate().map(|(i, (_, path, _, _))| {
            let col = i % 8; let row = i / 8;
            (RectF::new(pill.x + 18.0 + col as f32 * 75.0, pill.y + 72.0 + row as f32 * 103.0, 70.0, 96.0), path.clone())
        }).collect();
        self.launchpad_hits = lp_hits;
        let calc_result = if self.launchpad_open { eval_calc(&self.launchpad_query) } else { None };
        let lp_selected = self.launchpad_selected;
        let lp_page = self.launchpad_page;
        let lp_total_pages = self.launchpad_total_pages;
        let launchpad_open = self.launchpad_open;
        let launchpad_query = self.launchpad_query.clone();
        let satellite_rect = self.satellite_rect;
        let show_satellite = self.osd_banner.is_none();
        let launchpad_elapsed = self.launchpad_opened_at.elapsed().as_secs_f32();

        // Pre-scaled cover tiers (2x for HiDPI): expanded art is 56px,
        // compact wing art is 22px. Cached per cover URL, so a track change
        // is the only invalidation; morph frames blit near-final size
        // instead of re-resampling the 160px source every frame.
        let sharp_cover = if !st.media.cover_url.is_empty() {
            gpu.get_cached_bitmap(&format!("cover:sharp:{}", st.media.cover_url))
                .and_then(|src| {
                    let (tier, px) = if is_expanded {
                        ("expanded", 112)
                    } else {
                        ("compact", 44)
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
        let blur_cover = if !st.media.cover_url.is_empty() {
            gpu.get_cached_bitmap(&format!("cover:blur:{}", st.media.cover_url))
        } else {
            None
        };
        let cover_luma = st.media.cover_luma;
        let master_muted = snap.audio.muted;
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
            let moon_lit = Color::rgb_u8(251, 243, 223, 1.0);
            let moon_dim = Color::rgb_u8(242, 232, 208, 0.38);
            let slate_sub = Color::rgb_u8(169, 179, 198, 1.0);
            let slate_dim = Color::rgb_u8(163, 173, 192, 1.0);
            let ink_dark = Color::rgb_u8(20, 27, 43, 1.0);

            if launchpad_open {
                c.fill_rounded_rect(pill, 30.0, Color::rgba(11.0/255.0, 13.0/255.0, 19.0/255.0, 0.98));
                c.stroke_rounded_rect(pill, 30.0, Color::rgba(1.0, 1.0, 1.0, 0.12), 1.0);
                let search = RectF::new(pill.x + 22.0, pill.y + 16.0, pill.w - 44.0, 42.0);
                c.fill_rounded_rect(search, 16.0, Color::rgba(1.0, 1.0, 1.0, 0.075));
                c.draw_phosphor_icon("magnifying-glass", RectF::new(search.x + 9.0, search.cy() - 12.0, 24.0, 24.0), slate_sub, PhosphorWeight::Regular);
                if launchpad_query.is_empty() {
                    c.draw_text("搜索应用、算式，或直接拖入快捷方式…", RectF::new(search.x + 42.0, search.y, search.w - 110.0, search.h), 14.0, TextWeight::Normal, slate_dim.with_alpha(0.65), TextAlign::Left);
                    if lp_total_pages > 1 {
                        c.draw_text(&format!("滚轮翻页 {}/{}", lp_page + 1, lp_total_pages), RectF::new(search.right() - 108.0, search.y, 94.0, search.h), 11.5, TextWeight::Medium, slate_dim.with_alpha(0.75), TextAlign::Right);
                    }
                } else {
                    c.draw_text(&launchpad_query, RectF::new(search.x + 42.0, search.y, search.w - 90.0, search.h), 16.0, TextWeight::Normal, moon_lit, TextAlign::Left);
                }
                if let Some(value) = calc_result { c.draw_text(&format!("= {}", value), RectF::new(search.right() - 100.0, search.y, 86.0, search.h), 14.0, TextWeight::SemiBold, theme.accent, TextAlign::Right); }
                for (i, (name, _path, pinned, bmp)) in lp_items.iter().enumerate() {
                    let col = i % 8; let row = i / 8;
                    let tile = RectF::new(pill.x + 18.0 + col as f32 * 75.0, pill.y + 72.0 + row as f32 * 103.0, 70.0, 96.0);
                    let alpha = ((launchpad_elapsed - i as f32 * 0.018) / 0.13).clamp(0.0, 1.0);
                    if i == lp_selected { c.fill_rounded_rect(tile, 15.0, Color::rgba(1.0, 1.0, 1.0, 0.12 * alpha)); }
                    if let Some(icon) = bmp { c.draw_bitmap(icon, RectF::new(tile.cx() - 22.0, tile.y + 7.0, 44.0, 44.0), alpha); }
                    else { c.fill_rounded_rect(RectF::new(tile.cx() - 20.0, tile.y + 9.0, 40.0, 40.0), 11.0, Color::rgba(1.0, 1.0, 1.0, 0.12 * alpha)); }
                    if *pinned { c.fill_circle(tile.right() - 10.0, tile.y + 11.0, 3.0, theme.accent.with_alpha(alpha)); }
                    c.draw_text(name, RectF::new(tile.x + 2.0, tile.y + 56.0, tile.w - 4.0, 30.0), 10.0, TextWeight::Normal, moon.with_alpha(alpha), TextAlign::Center);
                }
                return;
            }

            // Corner radius interpolates continuously with pill height
            // (capsule ph/2 -> expanded card 30) instead of snapping at the
            // expanded threshold mid-morph.
            let morph_t = ((ph - 30.0) / 160.0).clamp(0.0, 1.0);
            // 32 (not 30): continuous corners read slightly smaller at the
            // same numeric radius, so compensate +2.
            let radius = (ph * 0.5) * (1.0 - morph_t) + 32.0 * morph_t;
            // Soft drop shadow
            c.fill_rounded_rect(
                RectF::new(pill.x - 2.0, pill.y + 4.0, pill.w + 4.0, pill.h + 2.0),
                radius + 2.0,
                Color::rgba(0.0, 0.0, 0.0, 0.44),
            );

            let is_media_expanded = is_expanded && active_tab == "media";
            if is_media_expanded {
                // Full-bleed blurred album cover backdrop (or moonlit mountain gradient fallback)
                c.fill_rounded_rect(pill, radius, Color::rgb_u8(13, 16, 26, 0.98));
                if let Some(ref blur_bmp) = blur_cover {
                    c.fill_rounded_bitmap_cover(pill, radius, blur_bmp);
                } else {
                    c.fill_gradient_rounded_rect(
                        pill,
                        radius,
                        Color::rgb_u8(17, 26, 45, 0.98),
                        Color::rgb_u8(26, 39, 64, 0.98),
                    );
                    c.fill_circle(pill.right() - 82.0, pill.y + 88.0, 68.0, Color::rgb_u8(246, 227, 180, 0.16));
                    c.fill_circle(pill.right() - 82.0, pill.y + 88.0, 24.0, Color::rgb_u8(247, 236, 208, 0.28));
                }
                // Adaptive scrim darkening: bright covers automatically receive deeper scrim so moon-white serif stays crisp
                let extra = ((cover_luma - 0.32).max(0.0) * 0.45).min(0.28);
                c.fill_horizontal_gradient_rounded_rect(
                    pill,
                    radius,
                    Color::rgb_u8(8, 12, 21, (0.80 + extra * 0.45).min(0.94)),
                    Color::rgb_u8(8, 12, 21, (0.14 + extra * 0.70).min(0.56)),
                );
                c.fill_gradient_rounded_rect(
                    pill,
                    radius,
                    Color::rgb_u8(8, 12, 21, (0.16 + extra * 0.45).min(0.45)),
                    Color::rgb_u8(8, 12, 21, (0.88 + extra * 0.25).min(0.96)),
                );
                // Top specular rim + inner hairline border
                c.draw_line(
                    pill.x + radius,
                    pill.y + 1.0,
                    pill.right() - radius,
                    pill.y + 1.0,
                    Color::rgba(1.0, 1.0, 1.0, 0.24),
                    1.0,
                );
                c.stroke_rounded_rect(
                    pill.inset(0.5, 0.5),
                    radius,
                    Color::rgba(1.0, 1.0, 1.0, 0.11),
                    1.0,
                );
            } else {
                c.fill_rounded_rect(pill, radius, Color::rgba(0.0, 0.0, 0.0, 1.0));
            }

            if let Some(activity) = secondary.as_ref() {
                let progress = self.bubble_spring.value.clamp(0.0, 1.0);
                if progress < 0.96 {
                    let neck_half = (bubble_d * 0.28 * (1.0 - progress)).max(1.0);
                    c.fill_liquid_neck(pill.right() - 1.0, self.bubble_rect.cx(), self.bubble_rect.cy(), neck_half, Color::rgba(0.0, 0.0, 0.0, 1.0));
                }
                let radius = bubble_d * 0.5 * progress;
                c.fill_circle(self.bubble_rect.cx(), self.bubble_rect.cy(), radius, Color::rgba(0.0, 0.0, 0.0, 1.0));
                if progress > 0.55 {
                    if activity.kind == ActivityKind::Media && !st.media.cover_url.is_empty() {
                        if let Some(ref bmp) = sharp_cover {
                            let art = RectF::new(self.bubble_rect.cx() - radius * 0.68, self.bubble_rect.cy() - radius * 0.68, radius * 1.36, radius * 1.36);
                            c.fill_rounded_bitmap_cover(art, art.w * 0.5, bmp);
                        } else {
                            c.draw_island_tab_icon("media", self.bubble_rect, moon);
                        }
                    } else if activity.kind == ActivityKind::Media {
                        c.draw_island_tab_icon("media", self.bubble_rect, moon);
                    } else if activity.kind == ActivityKind::Timer {
                        c.fill_circle(self.bubble_rect.cx() - 8.0, self.bubble_rect.cy(), 3.0, theme.accent);
                        let mins = activity.badge_text.split(':').next().unwrap_or("0");
                        c.draw_text(mins, RectF::new(self.bubble_rect.x + 11.0, self.bubble_rect.y, bubble_d - 12.0, bubble_d), 10.0, TextWeight::Bold, moon, TextAlign::Center);
                    } else {
                        c.draw_island_tab_icon(&activity.tab, self.bubble_rect, moon);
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
                    let green = Color::rgb_u8(93, 230, 145, 1.0);
                    let red = Color::rgb_u8(255, 86, 92, 1.0);
                    let icon_cx = pill.x + 23.0;
                    let icon_cy = pill.cy();
                    match osd.kind {
                        BannerKind::Volume => c.draw_phosphor_icon(
                            if osd.muted { "speaker-slash" } else { "speaker-high" },
                            RectF::new(icon_cx - 12.0, icon_cy - 12.0, 24.0, 24.0),
                            if osd.muted { theme.danger } else { moon },
                            PhosphorWeight::Duotone,
                        ),
                        BannerKind::Brightness => c.draw_phosphor_icon(
                            "sun",
                            RectF::new(icon_cx - 12.0, icon_cy - 12.0, 24.0, 24.0),
                            moon,
                            PhosphorWeight::Duotone,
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
                    }
                    let pct_str = if matches!(osd.kind, BannerKind::Volume) && osd.muted { "静音".into() } else { format!("{}%", osd.pct) };
                    if matches!(osd.kind, BannerKind::Volume | BannerKind::Brightness) {
                        // 16-segment macOS-style HUD bar with smooth fractional tip brightness.
                        let seg_count = 16usize;
                        let gap = 2.0;
                        let total_w = (pill.w - 110.0).max(80.0);
                        let seg_w = (total_w - gap * (seg_count as f32 - 1.0)) / seg_count as f32;
                        let start_x = pill.x + 50.0;
                        let seg_y = pill.cy() - 3.0;
                        let lit = if osd.muted { 0.0 } else { (osd.pct as f32 / 100.0) * seg_count as f32 };
                        let active_col = if osd.muted { theme.danger } else { moon };
                        let off_col = Color::rgba(1.0, 1.0, 1.0, 0.16);
                        for i in 0..seg_count {
                            let seg_r = RectF::new(start_x + i as f32 * (seg_w + gap), seg_y, seg_w, 6.0);
                            let fill = (lit - i as f32).clamp(0.0, 1.0);
                            let col = if osd.muted {
                                off_col
                            } else if fill >= 0.99 {
                                active_col
                            } else if fill > 0.05 {
                                active_col.with_alpha(0.16 + fill * 0.84)
                            } else {
                                off_col
                            };
                            c.fill_rounded_rect(seg_r, 1.6, col);
                        }
                        c.draw_text(&pct_str, RectF::new(pill.right() - 52.0, pill.y, 40.0, pill.h), 11.0, TextWeight::Bold, if osd.muted { theme.danger } else { white }, TextAlign::Right);
                    } else {
                        if osd.kind != BannerKind::TimerDone {
                            c.draw_text(&osd.label, RectF::new(pill.x + 43.0, pill.y, 96.0, pill.h), 12.0, TextWeight::SemiBold, white, TextAlign::Left);
                        }
                        if osd.kind == BannerKind::TimerDone {
                            let elapsed = 3.0 - osd.expires_at.saturating_duration_since(Instant::now()).as_secs_f32();
                            let color = if (elapsed * 3.2).sin() > -0.1 { green } else { green.with_alpha(0.2) };
                            c.draw_text(&osd.label, RectF::new(pill.x + 40.0, pill.y, 145.0, pill.h), 13.0, TextWeight::Bold, color, TextAlign::Left);
                        } else {
                            c.draw_text(&pct_str, RectF::new(pill.x + 145.0, pill.y, 52.0, pill.h), 12.0, TextWeight::Bold, if osd.kind == BannerKind::LowBattery { red } else { white }, TextAlign::Right);
                            c.draw_arc_ring(pill.right()-27.0, pill.cy(), 12.0, 3.0, osd.pct as f32 / 100.0, Color::rgba(1.0,1.0,1.0,0.16), if osd.kind == BannerKind::LowBattery { red } else { green });
                        }
                    }
                } else {
                    if slot.slot == "timer" {
                        // Apple Dynamic Island minimal timer UI: clean green open-arc timer on left,
                        // crisp M:SS + thin bar + two round dark buttons on right.
                        let apple_green = Color::rgb_u8(76, 217, 100, 1.0);
                        c.draw_phosphor_icon(
                            "apple-timer",
                            RectF::new(pill.x + 22.0, pill.cy() - 13.0, 26.0, 26.0),
                            apple_green,
                            PhosphorWeight::Regular,
                        );
                        let mins = timer_remaining_sec / 60;
                        let secs = timer_remaining_sec % 60;
                        let pause = RectF::new(pill.right() - 78.0, pill.cy() - 14.0, 28.0, 28.0);
                        let close = RectF::new(pill.right() - 42.0, pill.cy() - 14.0, 28.0, 28.0);
                        let time_r = RectF::new(pause.x - 104.0, pill.y + 4.0, 92.0, 30.0);
                        c.draw_text(&format!("{mins}:{secs:02}"), time_r, 23.0, TextWeight::Bold, white, TextAlign::Right);
                        let track = RectF::new(pause.x - 74.0, pill.bottom() - 10.0, 62.0, 2.5);
                        c.fill_rounded_rect(track, 1.25, Color::rgba(1.0, 1.0, 1.0, 0.16));
                        let remain = if timer_total_sec > 0 { timer_remaining_sec as f32 / timer_total_sec as f32 } else { 0.0 };
                        c.fill_rounded_rect(RectF::new(track.x, track.y, track.w * remain.clamp(0.0, 1.0), track.h), 1.25, apple_green);
                        let p_col = if hover_pos.is_some_and(|(hx, hy)| pause.contains(hx, hy)) { Color::rgb_u8(62, 65, 72, 1.0) } else { Color::rgb_u8(40, 42, 47, 1.0) };
                        let c_col = if hover_pos.is_some_and(|(hx, hy)| close.contains(hx, hy)) { Color::rgb_u8(62, 65, 72, 1.0) } else { Color::rgb_u8(40, 42, 47, 1.0) };
                        c.fill_circle(pause.cx(), pause.cy(), 14.0, p_col);
                        c.fill_circle(close.cx(), close.cy(), 14.0, c_col);
                        c.draw_phosphor_icon(if timer_running { "pause" } else { "play" }, pause.inset(7.0, 7.0), white, PhosphorWeight::Fill);
                        c.draw_phosphor_icon("x", close.inset(7.5, 7.5), white, PhosphorWeight::Regular);
                        hits.push(Hit { rect: pause, action: AppAction::IslandTimerToggle });
                        hits.push(Hit { rect: close, action: AppAction::IslandTimerCancel });
                    } else {
                    // Compact media: circular cover on left + live lyric/title in center + orange bars on right.
                    if slot.slot == "media" {
                        let art = RectF::new(pill.x + 8.0, pill.cy() - 11.0, 22.0, 22.0);
                        if let Some(ref bmp) = sharp_cover {
                            c.fill_rounded_bitmap_cover(art, 11.0, bmp);
                        } else {
                            c.fill_circle(art.cx(), art.cy(), 11.0, Color::rgb_u8(52, 58, 72, 1.0));
                            c.fill_circle(art.cx() + 2.0, art.cy() - 2.0, 4.0, moon.with_alpha(0.8));
                        }
                        let base_x = pill.right() - 28.0;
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
                                Color::rgb_u8(255, 145, 62, 1.0),
                            );
                        }
                        let lyric_text = if !slot.badge_text.is_empty() {
                            slot.badge_text.as_str()
                        } else {
                            st.media.title.as_str()
                        };
                        if !lyric_text.is_empty() && pill.w > 110.0 {
                            c.draw_serif_text(
                                lyric_text,
                                RectF::new(art.right() + 8.0, pill.y, (base_x - art.right() - 16.0).max(40.0), pill.h - 2.0),
                                12.5,
                                TextWeight::SemiBold,
                                moon_lit,
                                TextAlign::Center,
                            );
                        }
                        if st.media.dur_sec > 1.0 {
                            let ratio = (live_pos_sec / st.media.dur_sec).clamp(0.0, 1.0) as f32;
                            let track_w = (pill.w - 36.0).max(20.0);
                            let track_x = pill.x + 18.0;
                            let track_y = pill.bottom() - 2.4;
                            c.fill_rounded_rect(RectF::new(track_x, track_y, track_w, 1.5), 0.75, Color::rgba(1.0, 1.0, 1.0, 0.12));
                            c.fill_rounded_rect(RectF::new(track_x, track_y, track_w * ratio, 1.5), 0.75, moon.with_alpha(0.85));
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
                    if show_satellite {
                        let r = satellite_rect;
                        c.fill_circle(r.cx(), r.cy(), r.w * 0.5, Color::rgba(0.0, 0.0, 0.0, 0.86));
                        c.draw_phosphor_icon("grid-four", r.inset(3.0, 3.0), moon_lit, PhosphorWeight::Fill);
                    }
                    }
                }
                return;
            }

            // ---- Expanded Media (Moonlit Vinyl Liner-Notes Layout — merged top row, zero wasted height!) ----
            if active_tab == "media" {
                let pad_x = 18.0;
                let pad_top = 16.0;
                let inner_x = pill.x + pad_x;
                let inner_w = pill.w - pad_x * 2.0;

                // Row 1: 56x56 Cover + Serif Title/Artist + 28x28 Icon Tabs + 4-bar Moon-White Equalizer
                let art = RectF::new(inner_x, pill.y + pad_top, 56.0, 56.0);
                if let Some(ref bmp) = sharp_cover {
                    c.fill_rounded_bitmap_cover(art, 11.0, bmp);
                } else {
                    c.fill_gradient_rounded_rect(
                        art,
                        10.0,
                        Color::rgb_u8(38, 54, 82, 0.96),
                        Color::rgb_u8(16, 24, 42, 0.98),
                    );
                    c.fill_circle(art.cx() + 8.0, art.cy() - 8.0, 11.0, moon.with_alpha(0.75));
                }
                c.stroke_rounded_rect(art, 11.0, Color::rgba(1.0, 1.0, 1.0, 0.18), 1.0);

                // Right-aligned equalizer (4 bars) + icon tabs (28x28 each)
                let eq_w = 22.0;
                let eq_x = pill.right() - pad_x - eq_w;
                let eq_cy = pill.y + pad_top + 14.0;
                for i in 0..4 {
                    let h = if st.media.playing {
                        let phase = wave_phase + i as f32 * 1.35;
                        4.0 + ((phase.sin() * 0.5 + 0.5) * 11.0)
                    } else {
                        3.5
                    };
                    c.fill_rounded_rect(
                        RectF::new(eq_x + i as f32 * 5.2, eq_cy - h * 0.5, 2.2, h),
                        1.1,
                        moon,
                    );
                }

                let shown_tabs: Vec<_> = tabs.iter().take(5).collect();
                let tabs_total_w = shown_tabs.len() as f32 * 28.0;
                let mut tx = eq_x - 8.0 - tabs_total_w;
                for t in &shown_tabs {
                    let tr = RectF::new(tx, pill.y + pad_top, 28.0, 28.0);
                    let active = t.id == active_tab;
                    let hov = hover_pos.is_some_and(|(hx, hy)| tr.contains(hx, hy));
                    if active {
                        c.fill_rounded_rect(tr, 14.0, moon.with_alpha(0.15));
                    } else if hov {
                        c.fill_rounded_rect(tr, 14.0, Color::rgba(1.0, 1.0, 1.0, 0.08));
                    }
                    c.draw_island_tab_icon(
                        &t.id,
                        tr,
                        if active { moon } else { slate_dim },
                    );
                    tab_hits.push((tr, t.id.clone()));
                    tx += 28.0;
                }

                // Title (Noto Serif SC 16px Bold) & Artist (12px slate) between cover and tabs
                let meta_x = art.right() + 12.0;
                let meta_w = (eq_x - 8.0 - tabs_total_w - meta_x - 6.0).max(60.0);
                let title = if st.media.title.is_empty() {
                    "当前无媒体播放"
                } else {
                    &st.media.title
                };
                let artist = if st.media.artist.is_empty() {
                    if st.media.app_name.is_empty() {
                        "等待音频同步"
                    } else {
                        &st.media.app_name
                    }
                } else {
                    &st.media.artist
                };
                c.draw_serif_text(
                    title,
                    RectF::new(meta_x, art.y + 6.0, meta_w, 24.0),
                    16.0,
                    TextWeight::Bold,
                    white,
                    TextAlign::Left,
                );
                c.draw_text(
                    artist,
                    RectF::new(meta_x, art.y + 31.0, meta_w, 18.0),
                    12.0,
                    TextWeight::Normal,
                    slate_sub,
                    TextAlign::Left,
                );

                // Row 2: Frameless 22px Serif Karaoke Lyric + 13px Next Line
                let lyric_y = pill.y + 92.0;
                let lyric_rect = RectF::new(inner_x, lyric_y, inner_w, 34.0);
                let live_lyric_pos = (live_pos_sec + st.media.lyric_offset_sec).max(0.0);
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
                        22.0,
                        TextWeight::Bold,
                        moon_dim,
                        moon_lit,
                    );
                } else {
                    let cur_lyric = if !st.media.lyric_cur.is_empty() {
                        st.media.lyric_cur.as_str()
                    } else if st.media.active {
                        title
                    } else {
                        "打开波点音乐开始播放"
                    };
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
                        22.0,
                        TextWeight::Bold,
                        moon_dim,
                        moon_lit,
                        live_prog,
                    );
                }
                let next_lyric = if !st.media.lyric_next.is_empty() {
                    st.media.lyric_next.as_str()
                } else if st.media.lyric_offset_sec.abs() > 0.05 {
                    ""
                } else {
                    ""
                };
                if !next_lyric.is_empty() {
                    c.draw_serif_text(
                        next_lyric,
                        RectF::new(inner_x, lyric_y + 35.0, inner_w, 22.0),
                        13.0,
                        TextWeight::Normal,
                        slate_dim,
                        TextAlign::Left,
                    );
                }

                // Row 3: 2px Hairline Progress Bar + mm:ss timestamps
                let pbar_row_y = pill.bottom() - 68.0;
                let fmt_ms = |secs: f64| -> String {
                    let s = secs.max(0.0).floor() as u64;
                    format!("{}:{:02}", s / 60, s % 60)
                };
                let pos_str = fmt_ms(live_pos_sec);
                let dur_str = fmt_ms(st.media.dur_sec);
                c.draw_text(
                    &pos_str,
                    RectF::new(inner_x, pbar_row_y, 34.0, 16.0),
                    11.0,
                    TextWeight::Normal,
                    slate_dim,
                    TextAlign::Left,
                );
                c.draw_text(
                    &dur_str,
                    RectF::new(inner_x + inner_w - 34.0, pbar_row_y, 34.0, 16.0),
                    11.0,
                    TextWeight::Normal,
                    slate_dim,
                    TextAlign::Right,
                );
                let ratio = if st.media.dur_sec > 1.0 {
                    (live_pos_sec / st.media.dur_sec).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                let pbar = RectF::new(inner_x + 40.0, pbar_row_y + 7.0, inner_w - 80.0, 2.0);
                c.fill_rounded_rect(pbar, 1.0, Color::rgba(1.0, 1.0, 1.0, 0.14));
                c.fill_rounded_rect(
                    RectF::new(pbar.x, pbar.y, pbar.w * ratio, pbar.h),
                    1.0,
                    moon,
                );

                // Row 4: Three-column Controls (Left: -0.5/+0.5, Center: Prev / 38px Solid Moon Play / Next, Right: Mute)
                let ctrl_cy = pill.bottom() - 29.0;
                let nud_minus = RectF::new(inner_x, ctrl_cy - 16.0, 40.0, 32.0);
                let nud_plus = RectF::new(inner_x + 40.0, ctrl_cy - 16.0, 40.0, 32.0);
                for (r, lbl, delta) in [(nud_minus, "−0.5", -0.5), (nud_plus, "+0.5", 0.5)] {
                    let hov = hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy));
                    if hov {
                        c.fill_rounded_rect(r.inset(2.0, 4.0), 8.0, Color::rgba(1.0, 1.0, 1.0, 0.10));
                    }
                    c.draw_text(
                        lbl,
                        r,
                        12.0,
                        TextWeight::Medium,
                        if hov { moon } else { Color::rgb_u8(154, 164, 184, 1.0) },
                        TextAlign::Center,
                    );
                    hits.push(Hit {
                        rect: r,
                        action: AppAction::LyricOffsetNudge(delta),
                    });
                }

                let cx = pill.cx();
                let prev_r = RectF::new(cx - 72.0, ctrl_cy - 18.0, 40.0, 36.0);
                let play_r = RectF::new(cx - 19.0, ctrl_cy - 19.0, 38.0, 38.0);
                let next_r = RectF::new(cx + 32.0, ctrl_cy - 18.0, 40.0, 36.0);

                for (r, kind, act) in [(prev_r, "prev", "prev"), (next_r, "next", "next")] {
                    let hov = hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy));
                    if hov {
                        c.fill_rounded_rect(r, 18.0, Color::rgba(1.0, 1.0, 1.0, 0.10));
                    }
                    c.draw_transport_icon(kind, r, white);
                    hits.push(Hit {
                        rect: r,
                        action: AppAction::MediaControl(act),
                    });
                }

                // Sole solid circle: 38x38 moon-white Play/Pause button
                let play_hov = hover_pos.is_some_and(|(hx, hy)| play_r.contains(hx, hy));
                c.fill_rounded_rect(
                    play_r,
                    19.0,
                    if play_hov { moon_lit } else { moon },
                );
                c.draw_transport_icon(
                    if st.media.playing { "pause" } else { "play" },
                    play_r,
                    ink_dark,
                );
                hits.push(Hit {
                    rect: play_r,
                    action: AppAction::MediaControl("toggle"),
                });

                // Right column: Mute / Volume toggle (keeps 3-column symmetry + practical control)
                let mute_r = RectF::new(inner_x + inner_w - 40.0, ctrl_cy - 18.0, 40.0, 36.0);
                let mute_hov = hover_pos.is_some_and(|(hx, hy)| mute_r.contains(hx, hy));
                if mute_hov {
                    c.fill_rounded_rect(mute_r, 18.0, Color::rgba(1.0, 1.0, 1.0, 0.10));
                }
                c.draw_transport_icon(
                    if master_muted { "muted" } else { "volume" },
                    mute_r,
                    if master_muted { moon } else { white.with_alpha(0.88) },
                );
                hits.push(Hit {
                    rect: mute_r,
                    action: AppAction::ToggleMasterMute,
                });
                return;
            }

            // ---- Expanded Multi-Tab Panel (non-media tabs) ----
            let tab_y = pill.y + 12.0;
            let mut tx = pill.x + 14.0;
            for t in &tabs {
                let tw = (t.label.chars().count() as f32 * 13.0 + 22.0).clamp(54.0, 84.0);
                let tr = RectF::new(tx, tab_y, tw, 24.0);
                let active = t.id == active_tab;
                let hov = hover_pos.is_some_and(|(hx, hy)| tr.contains(hx, hy));
                let bg = if active {
                    moon.with_alpha(0.18)
                } else if hov {
                    Color::rgba(1.0, 1.0, 1.0, 0.10)
                } else {
                    Color::rgba(0.0, 0.0, 0.0, 0.0)
                };
                c.fill_rounded_rect(tr, 12.0, bg);
                c.draw_text(
                    &t.label,
                    tr,
                    11.5,
                    if active { TextWeight::SemiBold } else { TextWeight::Normal },
                    if active { moon } else { muted },
                    TextAlign::Center,
                );
                tab_hits.push((tr, t.id.clone()));
                tx += tw + 6.0;
            }

            let body = RectF::new(pill.x + 16.0, pill.y + 44.0, pill.w - 32.0, pill.h - 58.0);
            match active_tab.as_str() {
                "media" => {}
                "focus" => {
                    let mins = self.timer_remaining_sec / 60;
                    let secs = self.timer_remaining_sec % 60;
                    let prog = if self.timer_total_sec > 0 {
                        self.timer_remaining_sec as f32 / self.timer_total_sec as f32
                    } else {
                        0.0
                    };
                    c.draw_text(
                        &format!("{mins:02}:{secs:02}"),
                        RectF::new(body.x + 6.0, body.y + 4.0, 110.0, 42.0),
                        27.0,
                        TextWeight::Bold,
                        white,
                        TextAlign::Center,
                    );

                    let progress = RectF::new(body.x + 12.0, body.y + 53.0, body.w - 24.0, 3.0);
                    c.fill_rounded_rect(progress, 1.5, Color::rgba(1.0,1.0,1.0,0.16));
                    c.fill_rounded_rect(RectF::new(progress.x, progress.y, progress.w * prog.clamp(0.0,1.0), progress.h), 1.5, theme.accent);
                    let b1 = RectF::new(body.x + 126.0, body.y + 7.0, 90.0, 30.0);
                    let b2 = RectF::new(body.x + 222.0, body.y + 7.0, 82.0, 30.0);
                    let b3 = RectF::new(body.x + 310.0, body.y + 7.0, 82.0, 30.0);
                    let dark_t = Theme::DARK;
                    draw_pill_button(
                        c,
                        b1,
                        if self.timer_running { "暂停" } else { "继续" },
                        self.timer_running,
                        hover_pos.is_some_and(|(x, y)| b1.contains(x, y)),
                        &dark_t,
                    );
                    draw_pill_button(
                        c,
                        b2,
                        "重置",
                        false,
                        hover_pos.is_some_and(|(x, y)| b2.contains(x, y)),
                        &dark_t,
                    );
                    draw_pill_button(
                        c,
                        b3,
                        "关闭",
                        false,
                        hover_pos.is_some_and(|(x, y)| b3.contains(x, y)),
                        &dark_t,
                    );
                    hits.push(Hit { rect: b1, action: AppAction::IslandTimerToggle });
                    hits.push(Hit { rect: b2, action: AppAction::IslandTimerReset(self.timer_total_sec.max(60)) });
                    hits.push(Hit { rect: b3, action: AppAction::IslandTimerCancel });
                    for (i, minutes) in [5u32, 10, 15, 25, 45].iter().enumerate() {
                        let chip = RectF::new(body.x + 12.0 + i as f32 * 72.0, body.y + 68.0, 64.0, 27.0);
                        draw_pill_button(c, chip, &format!("{minutes} 分"), self.timer_total_sec == *minutes * 60, hover_pos.is_some_and(|(x,y)| chip.contains(x,y)), &dark_t);
                        hits.push(Hit { rect: chip, action: AppAction::IslandTimerReset(*minutes * 60) });
                    }

                    // Quick note display
                    let note_r = RectF::new(body.x + 12.0, body.y + 101.0, body.w - 24.0, 38.0);
                    c.fill_rounded_rect(note_r, 12.0, Color::rgba(1.0, 1.0, 1.0, 0.08));
                    let note_txt = if cfg.island.note.is_empty() {
                        "专注番茄钟 · 原生 GPU 计时"
                    } else {
                        &cfg.island.note
                    };
                    c.draw_text_ex(
                        note_txt,
                        note_r.inset(10.0, 8.0),
                        12.0,
                        TextWeight::Normal,
                        muted,
                        TextAlign::Left,
                        true,
                        false,
                    );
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
                _ => {
                    // Quick actions 3x3 grid
                    let actions_grid: &[(&str, bool, AppAction)] = &[
                        ("启动台", false, AppAction::ToggleLaunchpad),
                        ("台前调度", false, AppAction::ToggleStageWall),
                        ("屏幕取色", false, AppAction::StartColorPicker),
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
                        hits.push(Hit {
                            rect,
                            action: action.clone(),
                        });
                    }
                }
            }
        });

        self.hits = hits;
        self.tab_hits = tab_hits;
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
