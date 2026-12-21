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
use moonisle_core::launchpad::{eval_calc, filter_apps, order_apps_with_preferences, AppEntry};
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

#[derive(Clone)]
enum LaunchpadUiHit {
    ToggleCustomize,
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
    pub launchpad_customizing: bool,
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
    launchpad_hits: Vec<(RectF, String)>,
    launchpad_ui_hits: Vec<(RectF, LaunchpadUiHit)>,
    launchpad_search_rect: RectF,
    launchpad_search_clear_rect: RectF,
    launchpad_drag: Option<(String, String, (f32, f32), (f32, f32), bool)>,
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

    pub fn new(screen_w: i32, screen_h: i32) -> anyhow::Result<Self> {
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
            screen_h,
            w_spring: Spring::new(77.0, 235.0, 20.0),
            h_spring: Spring::new(30.0, 235.0, 20.0),
            hover_expand_spring: Spring::new(0.0, 240.0, 22.0),
            osd_pct_spring: Spring::new(50.0, 290.0, 28.0),
            osd_stretch_spring: Spring::new(0.0, 320.0, 18.0),
            osd_pulse_spring: Spring::new(0.0, 280.0, 17.0),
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
            bubble_spring: Spring::new(0.0, 210.0, 18.0),
            secondary_activity: None,
            manual_override: None,
            activity_signature: Vec::new(),
            launchpad_open: false,
            launchpad_customizing: false,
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
            launchpad_page_spring: Spring::new(0.0, 220.0, 24.0),
            launchpad_hits: Vec::new(),
            launchpad_ui_hits: Vec::new(),
            launchpad_search_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            launchpad_search_clear_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            launchpad_drag: None,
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
            kind,
            expires_at: Instant::now() + std::time::Duration::from_millis(1850),
        });
        self.dirty = true;
    }

    pub fn close_launchpad(&mut self) {
        if !self.launchpad_open {
            return;
        }
        self.launchpad_open = false;
        self.launchpad_customizing = false;
        self.launchpad_drag = None;
        self.expanded = self.launchpad_prev_expanded;
        self.active_tab = self.launchpad_prev_tab.clone();
        self.win.restore_no_activate();
        self.dirty = true;
    }

    pub fn reload_launchpad_apps(&mut self) {
        self.launchpad_apps = app_index::scan_apps();
        self.launchpad_dock_order = app_index::read_mydockfinder_pad_order();
        self.launchpad_last_scan = Some(Instant::now());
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
        let need_scan = self
            .launchpad_last_scan
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(30));
        if need_scan {
            self.launchpad_apps = app_index::scan_apps();
            self.launchpad_dock_order = app_index::read_mydockfinder_pad_order();
            self.launchpad_files = app_index::recent_files();
            self.launchpad_last_scan = Some(Instant::now());
        }
        self.launchpad_query.clear();
        self.launchpad_selected = 0;
        self.launchpad_page = 0;
        self.launchpad_page_spring.snap(0.0);
        self.launchpad_customizing = false;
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
        (self.launchpad_open && self.pill_rect.inset(-6.0, -6.0).contains(lx, ly))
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
                    if let Some((_, _, start, ref mut cur, ref mut moved)) = self.launchpad_drag {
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
                        if let Some((from_path, _name, _start, _cur, moved)) = self.launchpad_drag.take() {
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
                                    self.launchpad_drag = None;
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
                        0x1B => {
                            if !self.launchpad_query.is_empty() {
                                self.launchpad_query.clear();
                                self.launchpad_selected = 0;
                                self.launchpad_page = 0;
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
                            if self.launchpad_selected == 0 && self.launchpad_page > 0 {
                                self.launchpad_page -= 1;
                            } else {
                                self.launchpad_selected = self.launchpad_selected.saturating_sub(1);
                            }
                        }
                        0x27 => {
                            if self.launchpad_selected + 1 >= self.launchpad_hits.len()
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
                WindowEvent::Deactivated if self.launchpad_open && !self.launchpad_customizing => {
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
        if self.launchpad_open
            && (self.launchpad_opened_at.elapsed() < std::time::Duration::from_millis(450)
                || self.launchpad_customizing
                || self.launchpad_drag.is_some())
        {
            self.dirty = true;
            animating = true;
        }
        // Smooth Launchpad page transition spring
        self.launchpad_page_spring.set_target(self.launchpad_page as f32);
        if self.launchpad_page_spring.step(dt) {
            self.dirty = true;
            animating = true;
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
        // Subtle Apple compact pill hover breath
        let hovering_compact_pill = !self.expanded
            && !self.launchpad_open
            && self.osd_banner.is_none()
            && self.hover_pos.is_some_and(|(hx, hy)| self.pill_rect.contains(hx, hy));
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
        let next_secondary = activities.iter().enumerate()
            .find(|(i, _)| *i != primary_index)
            .map(|(_, activity)| activity.clone());
        // Allow detached secondary bubble during compact timer too (26 Mac dual Live Activities).
        let has_secondary = next_secondary.is_some();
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
        let finder_vis = finder.visible;
        let is_notch_tick = cfg.island.placement == "notch" && !finder_vis;
        let idle_width = (logical_screen_w * 0.04).clamp(68.0, 112.0);
        let hover_w = self.hover_expand_spring.value * 7.0;
        let hover_h = self.hover_expand_spring.value * 2.0;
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
            ((logical_screen_w * 0.22).clamp(336.0, 388.0) + hover_w, 40.0 + hover_h)
        } else {
            (
                if slot.slot == "idle" {
                    idle_width + hover_w
                } else {
                    slot.width + hover_w
                },
                (if is_notch_tick { 34.0 } else { 32.0 }) + hover_h,
            )
        };

        let expanding = target_w > self.w_spring.value || target_h > self.h_spring.value;
        let (stiffness, damping) = if expanding { (235.0, 19.5) } else { (270.0, 28.0) };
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
        let is_notch_mode = cfg.island.placement == "notch" && !finder.visible && !self.launchpad_open;
        let fallback_y = match cfg.island.placement.as_str() {
            "below" => 34,
            "notch" => 0,
            _ => 4,
        };
        let target_y = if finder.visible {
            if self.launchpad_open {
                finder.rect.bottom.max(fallback_y) + 8
            } else {
                finder.rect.top + ((finder.rect.bottom - finder.rect.top) - (32.0 * self.win.dpi_scale) as i32) / 2
            }
        } else if self.launchpad_open {
            fallback_y + 12
        } else {
            fallback_y
        };
        let detail_open =
            self.expanded && self.active_tab == "notif" && self.notif_selected.is_some();
        let need_tall = self.expanded || self.h_spring.value > 58.0;
        let (lp_w, lp_h) = self.launchpad_panel_dims();
        let target_win_w = if self.launchpad_open || self.w_spring.value > (Self::WIN_W as f32 - 20.0) {
            (lp_w.ceil() as i32 + 24).max(Self::WIN_W)
        } else {
            Self::WIN_W
        };
        let target_win_h = if self.lan_offer.is_some() {
            Self::WIN_H_EXPANDED
        } else if self.launchpad_open || self.h_spring.value > 350.0 {
            (lp_h.ceil() as i32 + 24).max(360)
        } else if self.osd_banner.is_some() {
            Self::WIN_H_COMPACT
        } else if detail_open || self.h_spring.value > 248.0 {
            Self::WIN_H_EXPANDED_TALL
        } else if need_tall {
            Self::WIN_H_EXPANDED
        } else {
            Self::WIN_H_COMPACT
        };
        let phys_w = (target_win_w as f32 * self.win.dpi_scale).round() as i32;
        self.win.set_bounds(
            (self.screen_w - phys_w) / 2,
            target_y,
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
        let tabs = get_visible_tabs(&cfg.island);
        if !tabs.iter().any(|t| t.id == self.active_tab) {
            if let Some(first) = tabs.first() {
                self.active_tab = first.id.clone();
            }
        }

        let max_pw = if self.launchpad_open { lp_w + 16.0 } else { 700.0 };
        let max_ph = if self.launchpad_open { lp_h + 16.0 } else { 320.0 };
        let pw = self.w_spring.value.clamp(68.0, max_pw);
        let ph = self.h_spring.value.clamp(28.0, max_ph);
        let px = (target_win_w as f32 - pw) * 0.5;
        let py = if is_notch_mode { 0.0 } else { 2.0 };
        let pill = RectF::new(px, py, pw, ph);
        self.pill_rect = pill;
        let is_expanded = self.expanded
            && self.osd_banner.is_none()
            && self.lan_offer.is_none()
            && self.lan_progress.is_none()
            && self.lan_completed.is_none()
            && self.lan_failed_until.is_none()
            && ph > 90.0;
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
        let lp_using_custom_order = !cfg.launchpad.custom_order.is_empty();

        let lp_items: Vec<_> = if self.launchpad_open {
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
            let page_size = (lp_cols * lp_rows).max(1);
            let total_pages = lp_source.len().div_ceil(page_size).max(1);
            self.launchpad_total_pages = total_pages;
            self.launchpad_page = self.launchpad_page.min(total_pages - 1);
            let skip = if self.launchpad_query.is_empty() {
                self.launchpad_page * page_size
            } else {
                0
            };
            let icon_px = (lp_icon_sz * self.win.dpi_scale).round().clamp(48.0, 96.0) as i32;
            let mut items: Vec<_> = lp_source
                .into_iter()
                .skip(skip)
                .take(page_size)
                .map(|app| {
                    let pinned = cfg.launchpad.pinned.iter().any(|p| p.eq_ignore_ascii_case(&app.path));
                    let hidden = cfg.launchpad.hidden.iter().any(|h| h.eq_ignore_ascii_case(&app.path));
                    let bmp = self.launchpad_icon_cache.get_or_extract(&app.path, icon_px).and_then(|icon| {
                        gpu.get_or_upload_bgra(&format!("launchpad:{}", app.path), icon.width, icon.height, &icon.pixels)
                    });
                    (app.name.clone(), app.path.clone(), pinned, hidden, bmp)
                })
                .collect();
            if !self.launchpad_query.is_empty() {
                for file in filter_apps(&self.launchpad_files, &self.launchpad_query)
                    .into_iter()
                    .take(page_size.saturating_sub(items.len()))
                {
                    items.push((file.name.clone(), file.path.clone(), false, false, None));
                }
            }
            items
        } else {
            Vec::new()
        };

        // Compute Launchpad grid geometry symmetrically inside `pill`
        let lp_top_bar_h = if lp_customizing { 98.0 } else { 62.0 };
        let lp_bottom_h = 34.0;
        let lp_grid_x = pill.x + 36.0;
        let lp_grid_y = pill.y + lp_top_bar_h;
        let lp_grid_w = (pill.w - 72.0).max(200.0);
        let lp_grid_h = (pill.h - lp_top_bar_h - lp_bottom_h).max(160.0);
        let lp_cell_w = lp_grid_w / lp_cols as f32;
        let lp_cell_h = lp_grid_h / lp_rows as f32;

        let lp_hits: Vec<(RectF, String)> = lp_items
            .iter()
            .enumerate()
            .map(|(i, (_, path, _, _, _))| {
                let col = i % lp_cols;
                let row = i / lp_cols;
                let cell = RectF::new(
                    lp_grid_x + col as f32 * lp_cell_w,
                    lp_grid_y + row as f32 * lp_cell_h,
                    lp_cell_w,
                    lp_cell_h,
                )
                .inset(4.0, 2.0);
                (cell, path.clone())
            })
            .collect();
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
        let lp_drag_bmp = lp_drag_state.as_ref().and_then(|(path, _, _, _, moved)| {
            if *moved {
                gpu.get_cached_bitmap(&format!("launchpad:{path}"))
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

                // Minimalist macOS obsidian dark glass Launchpad shell
                c.fill_gradient_rounded_rect(
                    pill,
                    32.0,
                    Color::rgb_u8(14, 14, 17, 0.96),
                    Color::rgb_u8(8, 8, 10, 0.98),
                );
                c.draw_line(
                    pill.x + 32.0,
                    pill.y + 1.0,
                    pill.right() - 32.0,
                    pill.y + 1.0,
                    Color::rgba(1.0, 1.0, 1.0, 0.10),
                    1.0,
                );
                c.stroke_rounded_rect(pill.inset(0.5, 0.5), 32.0, Color::rgba(1.0, 1.0, 1.0, 0.12), 1.0);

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

                // Minimal top-right icon buttons (Customize + Settings)
                let settings_btn = RectF::new(pill.right() - 48.0, pill.y + 17.0, 28.0, 28.0);
                let s_hov = hover_pos.is_some_and(|(hx, hy)| settings_btn.contains(hx, hy));
                if s_hov {
                    c.fill_circle(settings_btn.cx(), settings_btn.cy(), 14.0, Color::rgba(1.0, 1.0, 1.0, 0.12));
                }
                c.draw_phosphor_icon("gear", settings_btn.inset(6.0, 6.0), if s_hov { lp_white } else { lp_muted }, PhosphorWeight::Regular);
                lp_ui_hits.push((settings_btn, LaunchpadUiHit::Action(AppAction::OpenSettings)));

                if lp_customizing {
                    let done_btn = RectF::new(settings_btn.x - 60.0, pill.y + 18.0, 52.0, 26.0);
                    let d_hov = hover_pos.is_some_and(|(hx, hy)| done_btn.contains(hx, hy));
                    draw_pill_button(c, done_btn, "完成", true, d_hov, &dark_t);
                    lp_ui_hits.push((done_btn, LaunchpadUiHit::ToggleCustomize));
                } else {
                    let custom_btn = RectF::new(settings_btn.x - 36.0, pill.y + 17.0, 28.0, 28.0);
                    let c_hov = hover_pos.is_some_and(|(hx, hy)| custom_btn.contains(hx, hy));
                    if c_hov {
                        c.fill_circle(custom_btn.cx(), custom_btn.cy(), 14.0, Color::rgba(1.0, 1.0, 1.0, 0.12));
                    }
                    c.draw_phosphor_icon("grid-four", custom_btn.inset(6.0, 6.0), if c_hov { lp_white } else { lp_muted }, PhosphorWeight::Regular);
                    lp_ui_hits.push((custom_btn, LaunchpadUiHit::ToggleCustomize));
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
                    lp_ui_hits.push((add_r, LaunchpadUiHit::Action(AppAction::LaunchpadPickAddFiles)));
                    bx += 42.0;

                    let sync_r = RectF::new(bx, by, 80.0, bh);
                    draw_pill_button(c, sync_r, "同步 Dock", !lp_using_custom_order && lp_has_dock_order, hover_pos.is_some_and(|(hx, hy)| sync_r.contains(hx, hy)), &dark_t);
                    lp_ui_hits.push((sync_r, LaunchpadUiHit::Action(AppAction::LaunchpadSyncDockOrder)));
                    bx += 86.0;

                    if lp_hidden_count > 0 && bx + 68.0 <= bar.right() {
                        let rest_r = RectF::new(bx, by, 68.0, bh);
                        draw_pill_button(c, rest_r, &format!("恢复({lp_hidden_count})"), false, hover_pos.is_some_and(|(hx, hy)| rest_r.contains(hx, hy)), &dark_t);
                        lp_ui_hits.push((rest_r, LaunchpadUiHit::Action(AppAction::LaunchpadRestoreHidden)));
                    }
                }

                // Smooth horizontal page-slide offset driven by spring
                let slide_offset = ((lp_page as f32) - lp_page_spring_val).clamp(-1.2, 1.2) * lp_grid_w * 0.22;
                let dragged_path = lp_drag_state
                    .as_ref()
                    .and_then(|(p, _, _, _, moved)| moved.then_some(p.as_str()));

                for (i, (name, path, pinned, hidden, bmp)) in lp_items.iter().enumerate() {
                    let Some((base_tile, _)) = lp_hits.get(i) else { continue };
                    let tile = RectF::new(base_tile.x + slide_offset, base_tile.y, base_tile.w, base_tile.h);
                    let alpha = ((launchpad_elapsed - (i % lp_cols) as f32 * 0.014) / 0.14).clamp(0.0, 1.0);
                    let is_drag_src = dragged_path.is_some_and(|dp| dp.eq_ignore_ascii_case(path));
                    let hov = hover_pos.is_some_and(|(hx, hy)| base_tile.contains(hx, hy));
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

                    if lp_customizing {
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

            // Morphing progress: compact capsule (0.0) -> expanded island (1.0)
            let morph_t = ((ph - 32.0) / 160.0).clamp(0.0, 1.0);
            let pure_black = Color::rgba(0.0, 0.0, 0.0, 1.0);
            let pill_rim = Color::rgba(1.0, 1.0, 1.0, 0.11);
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

            if let Some(activity) = secondary.as_ref() {
                let progress = self.bubble_spring.value.clamp(0.0, 1.0);
                if progress < 0.96 {
                    let neck_half = (bubble_d * 0.28 * (1.0 - progress)).max(1.0);
                    c.fill_liquid_neck(pill.right() - 1.0, self.bubble_rect.cx(), self.bubble_rect.cy(), neck_half, pure_black);
                }
                let br = bubble_d * 0.5 * progress;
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
                    if show_satellite && !satellite_rect.w.is_nan() && satellite_rect.w > 1.0 {
                        let r = satellite_rect;
                        let s_hov = hover_pos.is_some_and(|(hx, hy)| r.contains(hx, hy));
                        c.fill_circle(r.cx(), r.cy(), r.w * 0.5, pure_black);
                        if !is_notch_mode {
                            c.stroke_circle(
                                r.cx(),
                                r.cy(),
                                r.w * 0.5 - 0.5,
                                Color::rgba(1.0, 1.0, 1.0, if s_hov { 0.28 } else { 0.12 }),
                                1.0,
                            );
                        }
                        c.draw_phosphor_icon("grid-four", r.inset(7.5, 7.5), Color::rgba(1.0, 1.0, 1.0, 0.88), PhosphorWeight::Fill);
                    }
                    }
                }
                return;
            }

            // ---- Unified 34px Atoll Icon Header (ALL expanded tabs) ----
            let hdr_pad_x = if is_notch_mode { 32.0 } else { 18.0 };
            let hdr_y = pill.y + 8.0;
            let mut tx = pill.x + hdr_pad_x;
            for t in &tabs {
                let tr = RectF::new(tx, hdr_y, 28.0, 28.0);
                let active = t.id == active_tab;
                let hov = hover_pos.is_some_and(|(hx, hy)| tr.contains(hx, hy));
                if active {
                    c.fill_rounded_rect(tr, 14.0, Color::rgba(1.0, 1.0, 1.0, 0.13));
                } else if hov {
                    c.fill_rounded_rect(tr, 14.0, Color::rgba(1.0, 1.0, 1.0, 0.08));
                }
                c.draw_island_tab_icon(
                    &t.id,
                    tr,
                    if active || hov { white } else { Color::rgba(1.0, 1.0, 1.0, 0.52) },
                );
                tab_hits.push((tr, t.id.clone()));
                tx += 34.0;
            }

            // Right header controls: Launchpad, Keep Awake, Settings + Apple filled battery capsule
            let mut rx = pill.right() - hdr_pad_x;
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
                ("grid-four", None, AppAction::ToggleLaunchpad),
            ] {
                rx -= 26.0;
                let br = RectF::new(rx, hdr_y + 1.0, 26.0, 26.0);
                let hov = hover_pos.is_some_and(|(hx, hy)| br.contains(hx, hy));
                if hov {
                    c.fill_rounded_rect(br, 13.0, Color::rgba(1.0, 1.0, 1.0, 0.12));
                }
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
                hits.push(Hit { rect: br, action });
                rx -= 6.0;
            }

            let body = RectF::new(pill.x + hdr_pad_x, pill.y + 42.0, pill.w - hdr_pad_x * 2.0, pill.h - 54.0);
            match active_tab.as_str() {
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
                _ => {
                    // Quick actions 3x3 grid
                    let actions_grid: &[(&str, bool, AppAction)] = &[
                        ("启动台", false, AppAction::ToggleLaunchpad),
                        ("偏好设置", false, AppAction::OpenSettings),
                        ("屏幕常亮", st.keep_awake, AppAction::ToggleKeepAwake),
                        ("护眼夜览", st.night_shift, AppAction::ToggleNightShift),
                        ("勿扰模式", st.dnd, AppAction::ToggleDnd),
                        ("桌面图标", st.desktop_icons_visible, AppAction::ToggleDesktopIcons),
                        ("切换深浅", st.dark_mode, AppAction::ToggleDarkMode),
                        ("添加组件", false, AppAction::OpenWidgetGallery),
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
