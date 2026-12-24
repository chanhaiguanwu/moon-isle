#![windows_subsystem = "windows"]

mod actions;
mod views;
mod worker;

use actions::AppAction;
use anyhow::Result;
use crossbeam_channel::unbounded;
use moonisle_core::config::{ConfigStore, WidgetItemConfig};
use moonisle_core::state::AppSnapshot;
use moonisle_gfx::device::GpuDevice;
use moonisle_gfx::surface::{WM_APP_TRAY, WM_APP_WAKE};
use moonisle_gfx::theme::Theme;
use moonisle_win32::drag_drop::start_file_drag_out;
use moonisle_win32::osd_suppress::{
    restart_mydockfinder, set_mydockfinder_osd_disabled, suppress_win10_native_osd,
};
use moonisle_win32::traybridge::OwnTrayIcon;
use moonisle_win32::keyhook::{configure_hook_flags, spawn_keyboard_hook_thread, HotkeyEvent};
use moonisle_win32::lan_share::{self, LanCommand, LanEvent};
use moonisle_win32::util::{set_os_dark_mode, shell_open, to_wide};
use moonisle_win32::minimize_watch::{start_minimize_watcher, MinimizeEvent};
use moonisle_win32::windows::{
    close_window, focus_window, get_cursor_pos, get_primary_monitor_rects,
    is_any_mouse_button_down, power_action, set_desktop_icons_visible, set_keep_awake,
    set_night_shift,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use views::island::{DynamicIslandView, MinimizedWindowEntry};
use views::minimize_flight::MinimizeFlightOverlay;
use views::settings::SettingsView;
use views::widget_gallery::WidgetGalleryView;
use views::widgets::WidgetsView;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, POINT};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, DispatchMessageW, GetCursorPos,
    MsgWaitForMultipleObjects, PeekMessageW, SetForegroundWindow, TrackPopupMenu, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PM_REMOVE, QS_ALLINPUT, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, WM_QUIT,
};
use worker::{BackgroundRuntime, WorkerCommand, WorkerEvent};

const CMD_TOGGLE_ISLAND: u32 = 1001;
const CMD_PLACE_TOP: u32 = 1002;
const CMD_PLACE_BELOW: u32 = 1003;
const CMD_TOGGLE_WIDGETS: u32 = 1004;
const CMD_OPEN_GALLERY: u32 = 1005;
const CMD_RESET_OFFSET: u32 = 1006;
const CMD_OPEN_SETTINGS: u32 = 1007;
const CMD_TOGGLE_LAUNCHPAD: u32 = 1008;
const CMD_PLACE_NOTCH: u32 = 1009;
const CMD_LAUNCH_AGENT_CLI: u32 = 1010;
const CMD_QUIT: u32 = 1099;

fn moonisle_data_dir() -> PathBuf {
    let dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("MoonIsle");
    let _ = std::fs::create_dir_all(&dir);
    let cfg_path = dir.join("config.json");
    // First-run seamless migration: import existing island & desktop widgets config from MacDesk-RS if present
    if !cfg_path.exists() {
        let legacy = ConfigStore::default_data_dir().join("config.json");
        if legacy.exists() {
            let _ = std::fs::copy(&legacy, &cfg_path);
        }
    }
    dir
}

fn trim_self_working_set() {
    #[link(name = "psapi")]
    unsafe extern "system" {
        fn EmptyWorkingSet(hprocess: windows::Win32::Foundation::HANDLE) -> i32;
    }
    unsafe {
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

fn show_tray_menu(
    hwnd: HWND,
    expanded: bool,
    placement: &str,
    widgets_enabled: bool,
    has_mdf: bool,
    default_agent_label: Option<&str>,
) -> Option<u32> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let append = |id: u32, text: &str, checked: bool| {
            let w = to_wide(text);
            let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(menu, flags, id as usize, PCWSTR(w.as_ptr()));
        };

        append(
            CMD_TOGGLE_ISLAND,
            if expanded { "收起月屿" } else { "展开月屿" },
            false,
        );
        append(CMD_TOGGLE_LAUNCHPAD, "打开启动台", false);
        if let Some(label) = default_agent_label {
            append(CMD_LAUNCH_AGENT_CLI, &format!("打开 {label}"), false);
        }
        append(CMD_OPEN_SETTINGS, "月屿偏好设置...", false);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        if has_mdf {
            append(CMD_PLACE_TOP, "位置：顶部贴边", placement != "below" && placement != "notch");
            append(CMD_PLACE_BELOW, "位置：菜单栏下方", placement == "below");
            append(CMD_PLACE_NOTCH, "位置：屏幕顶缘", placement == "notch");
        } else {
            append(CMD_PLACE_TOP, "位置：顶部悬浮", placement != "notch");
            append(CMD_PLACE_NOTCH, "位置：屏幕顶缘", placement == "notch");
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        append(CMD_TOGGLE_WIDGETS, "显示桌面小组件", widgets_enabled);
        append(CMD_OPEN_GALLERY, "添加桌面小组件...", false);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        append(CMD_RESET_OFFSET, "重置歌词同步偏移 (0.0s)", false);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        append(CMD_QUIT, "退出月屿 (MoonIsle)", false);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        if cmd.0 > 0 {
            Some(cmd.0 as u32)
        } else {
            None
        }
    }
}

fn main() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    // Single-instance guard (independent from MacDesk)
    let mutex_name = to_wide("Global\\MoonIsle_SingleInstance_Mutex_v1");
    let _single_mutex = unsafe { CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr())) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Ok(());
    }

    let mut cfg_store = ConfigStore::load_from(moonisle_data_dir())?;
    cfg_store.data.island.enabled = true;
    if cfg_store.data.agent_cli.items.is_empty() {
        let scanned = moonisle_win32::agent_cli::scan_agent_clis(&[]);
        if cfg_store.data.agent_cli.default_id.is_empty() {
            let pick = scanned
                .iter()
                .find(|i| i.id == "opencode" && i.detected)
                .or_else(|| scanned.iter().find(|i| i.detected));
            if let Some(p) = pick {
                cfg_store.data.agent_cli.default_id = p.id.clone();
            }
        }
        cfg_store.data.agent_cli.items = scanned;
        let _ = cfg_store.save();
    }

    let gpu = GpuDevice::new()?;
    let (mon_rect, _) = get_primary_monitor_rects();
    let screen_w = mon_rect.width().max(1280);
    let screen_h = mon_rect.height().max(720);

    let mut island = DynamicIslandView::new(screen_w, screen_h, &cfg_store.data)?;
    let mut widgets = WidgetsView::new(screen_w, screen_h, &cfg_store.data)?;
    let mut widget_gallery = WidgetGalleryView::new(screen_w, screen_h)?;
    let mut settings_view = SettingsView::new(screen_w, screen_h)?;

    // Host system tray icon directly on the island HWND (no MenuBar needed!)
    let _own_tray = OwnTrayIcon::add(island.win.hwnd(), WM_APP_TRAY, "月屿 · MoonIsle");

    if cfg_store.data.osd.replace_native {
        suppress_win10_native_osd(true);
    }
    if cfg_store.data.osd.suppress_mydockfinder_osd {
        if let Some(prev) = set_mydockfinder_osd_disabled(
            true,
            cfg_store.data.osd.mydockfinder_prev_mediatype.as_deref(),
        ) {
            if cfg_store.data.osd.mydockfinder_prev_mediatype.as_deref() != Some(prev.as_str()) {
                cfg_store.data.osd.mydockfinder_prev_mediatype = Some(prev);
                let _ = cfg_store.save();
            }
        }
    }

    let bg = BackgroundRuntime::start(
        island.win.hwnd().0 as isize,
        WM_APP_WAKE,
        cfg_store.data.clone(),
    );
    let lan = lan_share::start(std::env::var("COMPUTERNAME").unwrap_or_else(|_| "MoonIsle".into()));
    island.lan_phone_url = lan.phone_url.clone();
    let minimize_rx = start_minimize_watcher(island.win.hwnd().0 as isize, WM_APP_WAKE);
    let mut minimize_flight = MinimizeFlightOverlay::new(screen_w, screen_h);

    let mut snap = AppSnapshot::default();
    let mut actions: Vec<AppAction> = Vec::with_capacity(16);
    let (hotkey_tx, hotkey_rx) = unbounded();
    // Do not swallow hardware volume keys or Win combos; volume OSD is driven by WASAPI events.
    configure_hook_flags(false, false, false);
    spawn_keyboard_hook_thread(hotkey_tx);
    let mut last_frame = Instant::now();
    let mut last_clock_sec = chrono::Local::now().timestamp();
    let mut last_cover_meta: (String, f32, [u8; 3]) = (String::new(), 0.35, [0, 0, 0]);
    let mut keep_awake = false;
    let mut prev_mouse_down = false;
    let mut fullscreen_streak: u8 = 0;
    let mut bt_low_alerted: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut bt_baseline_ready = false;
    let mut bt_connected_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut running = true;
    let mut trimmed_after_boot = false;
    let mut last_periodic_trim = Instant::now();
    let boot_at = Instant::now();

    while running {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    running = false;
                    break;
                }
                let _ = TranslateMessage_safe(&msg);
                DispatchMessageW(&msg);
            }
        }
        if !running {
            break;
        }

        while let Ok(ev) = minimize_rx.try_recv() {
            match ev {
                MinimizeEvent::Minimized(info) => {
                    if cfg_store.data.island.minimize_to_island {
                        let icon_key = if !info.exe_path.is_empty() {
                            format!("minwin:icon:{}", info.exe_path.to_ascii_lowercase())
                        } else {
                            format!("minwin:hwnd:{}", info.hwnd)
                        };
                        if let Some(ref ic) = info.icon {
                            gpu.get_or_upload_bgra(&icon_key, ic.width, ic.height, &ic.pixels);
                        }
                        let dst = island.pill_screen_center_logical();
                        minimize_flight.spawn(&gpu, &info, dst, &icon_key, island.win.hwnd());
                        island.push_minimized_window(MinimizedWindowEntry {
                            hwnd: info.hwnd,
                            title: info.title,
                            app_name: info.app_name,
                            icon_key,
                        });
                    }
                }
                MinimizeEvent::Restored(hwnd) => {
                    island.remove_minimized_window(hwnd);
                }
            }
        }

        while let Ok(ev) = hotkey_rx.try_recv() {
            match ev {
                HotkeyEvent::ToggleLaunchpad => actions.push(AppAction::ToggleLaunchpad),
                HotkeyEvent::ToggleStageWall => actions.push(AppAction::ToggleStageWall),
                HotkeyEvent::StartColorPicker => actions.push(AppAction::StartColorPicker),
                _ => {}
            }
        }

        // Drain worker events
        while let Ok(ev) = bg.event_rx.try_recv() {
            match ev {
                WorkerEvent::Snapshot(new_snap) => {
                    let mut s = *new_snap;
                    s.media = snap.media.clone();
                    s.bluetooth_devices = snap.bluetooth_devices.clone();
                    s.weather = snap.weather.clone();
                    s.keep_awake = keep_awake;
                    if s.fullscreen_active {
                        fullscreen_streak = fullscreen_streak.saturating_add(1);
                    } else {
                        fullscreen_streak = 0;
                    }
                    s.fullscreen_active = fullscreen_streak >= 2;

                    let island_changed = s.fullscreen_active != snap.fullscreen_active
                        || s.audio.muted != snap.audio.muted
                        || s.mic_in_use != snap.mic_in_use
                        || s.cam_in_use != snap.cam_in_use
                        || s.notifications.len() != snap.notifications.len()
                        || s.stats.net_rx_bps != snap.stats.net_rx_bps
                        || s.ai_quota.compact_text != snap.ai_quota.compact_text
                        || s.dark_mode_os != snap.dark_mode_os;

                    let widgets_changed = s.stats.cpu_pct != snap.stats.cpu_pct
                        || s.stats.ram_pct != snap.stats.ram_pct
                        || s.stats.net_rx_bps != snap.stats.net_rx_bps
                        || s.ai_quota.compact_text != snap.ai_quota.compact_text
                        || s.dark_mode_os != snap.dark_mode_os;

                    snap = s;
                    if island_changed {
                        island.dirty = true;
                    }
                    if widgets_changed {
                        widgets.dirty = true;
                    }
                }
                WorkerEvent::MediaUpdate(mut m) => {
                    if !m.cover_url.is_empty() && m.cover_url == last_cover_meta.0 {
                        m.cover_luma = last_cover_meta.1;
                        m.cover_accent = last_cover_meta.2;
                    }
                    island.sync_media_clock(&m);
                    snap.media = m;
                    island.dirty = true;
                    widgets.dirty = true;
                }
                WorkerEvent::CoverReady {
                    url,
                    sharp,
                    blur,
                    luma,
                    accent,
                } => {
                    gpu.get_or_upload_bgra(
                        &format!("cover:sharp:{url}"),
                        sharp.width,
                        sharp.height,
                        &sharp.pixels,
                    );
                    gpu.get_or_upload_bgra(
                        &format!("cover:blur:{url}"),
                        blur.width,
                        blur.height,
                        &blur.pixels,
                    );
                    last_cover_meta = (url.clone(), luma, accent);
                    if snap.media.cover_url == url {
                        snap.media.cover_luma = luma;
                        snap.media.cover_accent = accent;
                    }
                    island.dirty = true;
                }
                WorkerEvent::VolumeOsd { volume, muted } => {
                    snap.audio.volume = volume;
                    snap.audio.muted = muted;
                    if cfg_store.data.osd.enabled {
                        island.trigger_osd("音量", volume, muted);
                    }
                    island.dirty = true;
                }
                WorkerEvent::BrightnessOsd { brightness } => {
                    snap.stats.brightness = brightness as i32;
                    if cfg_store.data.osd.enabled {
                        island.trigger_osd("亮度", brightness, false);
                    }
                    island.dirty = true;
                }
                WorkerEvent::BluetoothUpdate(devices) => {
                    if cfg_store.data.bluetooth.low_battery_alert {
                        for d in &devices {
                            if let Some(pct) = d.battery {
                                if d.connected && pct <= 20 && d.charging != Some(true) {
                                    if bt_low_alerted.insert(d.id.clone()) {
                                        island.trigger_bt_low_osd(&d.name, pct);
                                    }
                                } else if pct > 25 || d.charging == Some(true) {
                                    bt_low_alerted.remove(&d.id);
                                }
                            }
                        }
                    }
                    let current_ids: std::collections::HashSet<String> = devices
                        .iter()
                        .filter(|d| d.connected)
                        .map(|d| d.id.clone())
                        .collect();
                    if !bt_baseline_ready {
                        bt_baseline_ready = true;
                        bt_connected_ids = current_ids;
                    } else {
                        if cfg_store.data.bluetooth.enabled {
                            if let Some(dev) = pick_newly_connected_bt(&bt_connected_ids, &devices) {
                                island.trigger_bt_connected_osd(dev);
                            } else {
                                island.refresh_bt_connected_osd(&devices);
                            }
                        }
                        bt_connected_ids = current_ids;
                    }
                    snap.bluetooth_devices = devices;
                    island.dirty = true;
                }
                WorkerEvent::WeatherUpdate(w) => {
                    snap.weather = w;
                    island.dirty = true;
                    widgets.dirty = true;
                }
                WorkerEvent::InputStatusOsd {
                    kind,
                    active,
                    label,
                    badge,
                } => {
                    if cfg_store.data.osd.enabled && cfg_store.data.osd.input_status_enabled {
                        island.trigger_input_osd(kind, active, &label, &badge);
                    }
                    island.dirty = true;
                }
            }
        }

        while let Ok(ev) = lan.events.try_recv() {
            match ev {
                LanEvent::PeerList(peers) => {
                    island.lan_peers = peers;
                    if island.lan_send_path.is_some() {
                        island.dirty = true;
                    }
                }
                LanEvent::IncomingOffer { id, sender, file_name, file_size } => {
                    island.close_launchpad();
                    island.lan_offer = Some(views::island::LanIncomingOffer { id, sender, file_name, file_size });
                    island.lan_send_path = None;
                    island.lan_failed_until = None;
                    island.expanded = false;
                    island.dirty = true;
                }
                LanEvent::Progress { id, transferred, total } => {
                    island.lan_progress = Some((transferred, total, id));
                    island.lan_completed = None;
                    island.lan_failed_until = None;
                    island.dirty = true;
                }
                LanEvent::Completed { path, .. } => {
                    island.lan_progress = None;
                    island.lan_offer = None;
                    island.lan_failed_until = None;
                    island.lan_completed = Some((path, Instant::now() + Duration::from_secs(6)));
                    island.dirty = true;
                }
                LanEvent::Rejected { id } => {
                    if island.lan_offer.as_ref().is_some_and(|o| o.id == id) {
                        island.lan_offer = None;
                        island.dirty = true;
                    }
                }
                LanEvent::Failed { .. } => {
                    island.lan_progress = None;
                    island.lan_offer = None;
                    island.lan_failed_until = Some(Instant::now() + Duration::from_secs(4));
                    island.dirty = true;
                }
            }
        }

        // Global cursor hit-test for click-through outside pill + click-outside auto-collapse
        let (gx_phys, gy_phys) = get_cursor_pos();
        let scale = island.win.dpi_scale.max(0.5);
        island.update_global_cursor(gx_phys as f32 / scale, gy_phys as f32 / scale);

        let mouse_down = is_any_mouse_button_down();
        if mouse_down
            && !prev_mouse_down
            && (island.expanded
                || (island.launchpad_open
                    && !island.launchpad_customizing
                    && !island.launchpad_picker_open))
        {
            if !island.contains_screen_point(gx_phys, gy_phys) {
                island.close_launchpad();
                island.expanded = false;
                island.notif_selected = None;
                island.win.restore_no_activate();
                island.dirty = true;
            }
        }
        prev_mouse_down = mouse_down;

        // Handle UI events (including system tray icon hosted on island HWND)
        if let Some(right) = island.handle_events(&mut actions) {
            if right {
                let has_mdf = moonisle_win32::app_index::detect_mydockfinder().installed;
                let default_agent_label = cfg_store
                    .data
                    .agent_cli
                    .items
                    .iter()
                    .find(|i| i.id == cfg_store.data.agent_cli.default_id && i.detected)
                    .or_else(|| cfg_store.data.agent_cli.items.iter().find(|i| i.enabled && i.detected))
                    .map(|i| i.name.clone());
                if let Some(cmd) = show_tray_menu(
                    island.win.hwnd(),
                    island.expanded,
                    &cfg_store.data.island.placement,
                    cfg_store.data.widgets.enabled,
                    has_mdf,
                    default_agent_label.as_deref(),
                ) {
                    match cmd {
                        CMD_TOGGLE_ISLAND => {
                            island.expanded = !island.expanded;
                            island.dirty = true;
                        }
                        CMD_TOGGLE_LAUNCHPAD => {
                            island.toggle_launchpad();
                        }
                        CMD_LAUNCH_AGENT_CLI => {
                            actions.push(AppAction::AgentCliLaunchDefault);
                        }
                        CMD_OPEN_SETTINGS => {
                            settings_view.open_panel();
                        }
                        CMD_PLACE_TOP => {
                            cfg_store.data.island.placement = "split".into();
                            let _ = cfg_store.save();
                            bg.send(WorkerCommand::UpdateConfig(Box::new(cfg_store.data.clone())));
                            island.dirty = true;
                        }
                        CMD_PLACE_BELOW => {
                            cfg_store.data.island.placement = "below".into();
                            let _ = cfg_store.save();
                            bg.send(WorkerCommand::UpdateConfig(Box::new(cfg_store.data.clone())));
                            island.dirty = true;
                        }
                        CMD_PLACE_NOTCH => {
                            cfg_store.data.island.placement = "notch".into();
                            let _ = cfg_store.save();
                            bg.send(WorkerCommand::UpdateConfig(Box::new(cfg_store.data.clone())));
                            island.dirty = true;
                        }
                        CMD_TOGGLE_WIDGETS => {
                            cfg_store.data.widgets.enabled = !cfg_store.data.widgets.enabled;
                            let _ = cfg_store.save();
                            widgets.dirty = true;
                        }
                        CMD_OPEN_GALLERY => {
                            widget_gallery.open_gallery();
                        }
                        CMD_RESET_OFFSET => {
                            bg.send(WorkerCommand::ResetLyricOffset);
                        }
                        CMD_QUIT => {
                            running = false;
                        }
                        _ => {}
                    }
                }
            } else {
                island.expanded = !island.expanded;
                island.dirty = true;
            }
        }
        widgets.handle_events(&mut cfg_store.data, &mut actions);
        widget_gallery.handle_events(&mut actions);
        settings_view.handle_events(&mut actions);

        // Execute actions
        for act in actions.drain(..) {
            match act {
                AppAction::IslandTimerToggle => {
                    if !island.timer_active {
                        if island.timer_remaining_sec == 0 {
                            island.timer_total_sec = 25 * 60;
                            island.timer_remaining_sec = island.timer_total_sec;
                        }
                        island.timer_active = true;
                        island.timer_running = true;
                        island.expanded = false;
                        island.last_timer_tick = Instant::now();
                    } else {
                        island.timer_running = !island.timer_running;
                    }
                    island.dirty = true;
                }
                AppAction::IslandTimerReset(sec) => {
                    island.timer_total_sec = sec;
                    island.timer_remaining_sec = sec;
                    island.timer_active = true;
                    island.timer_running = true;
                    island.expanded = false;
                    island.last_timer_tick = Instant::now();
                    island.dirty = true;
                }
                AppAction::IslandTimerCancel => {
                    island.timer_running = false;
                    island.timer_active = false;
                    island.timer_remaining_sec = 0;
                    island.timer_total_sec = 0;
                    island.last_timer_tick = Instant::now();
                    island.dirty = true;
                }
                AppAction::IslandShelfAdd(paths) => {
                    for p in paths {
                        if !island.shelf_files.contains(&p) {
                            island.shelf_files.push(p);
                        }
                    }
                    island.dirty = true;
                }
                AppAction::IslandShelfRemove(idx) => {
                    if idx < island.shelf_files.len() {
                        island.shelf_files.remove(idx);
                        island.dirty = true;
                    }
                }
                AppAction::IslandShelfClear => {
                    island.shelf_files.clear();
                    island.dirty = true;
                }
                AppAction::IslandShelfDragOut(p) => {
                    start_file_drag_out(vec![p]);
                }
                AppAction::IslandLanAccept(id) => {
                    let _ = lan.commands.send(LanCommand::AcceptOffer(id));
                    island.lan_progress = Some((0, island.lan_offer.as_ref().map_or(0, |o| o.file_size), id));
                    island.lan_offer = None;
                    island.dirty = true;
                }
                AppAction::IslandLanReject(id) => {
                    let _ = lan.commands.send(LanCommand::RejectOffer(id));
                    island.lan_offer = None;
                    island.dirty = true;
                }
                AppAction::IslandLanSendMenu(path) => {
                    island.lan_send_path = Some(path);
                    island.dirty = true;
                }
                AppAction::IslandLanSendClose => {
                    island.lan_send_path = None;
                    island.dirty = true;
                }
                AppAction::IslandLanSend { path, addr } => {
                    let _ = lan.commands.send(LanCommand::SendFile { addr, path: PathBuf::from(path) });
                    island.lan_send_path = None;
                    island.lan_progress = Some((0, 0, 0));
                    island.dirty = true;
                }
                AppAction::IslandOpenFolder(path) => {
                    let _ = shell_open(&path, "");
                    island.lan_completed = None;
                    island.dirty = true;
                }
                AppAction::IslandLanDismiss => {
                    island.lan_completed = None;
                    island.lan_failed_until = None;
                    island.dirty = true;
                }
                AppAction::MediaControl(c) => bg.send(WorkerCommand::MediaCmd(c)),
                AppAction::LyricOffsetNudge(d) => bg.send(WorkerCommand::NudgeLyricOffset(d)),
                AppAction::ToggleMasterMute => bg.send(WorkerCommand::ToggleMute),
                AppAction::NotifSelect(id) => {
                    island.notif_selected = Some(id);
                    island.dirty = true;
                }
                AppAction::NotifCloseDetail => {
                    island.notif_selected = None;
                    island.dirty = true;
                }
                AppAction::NotifOpen(id) => {
                    if let Some(n) = snap.notifications.iter().find(|n| n.id == id) {
                        shell_open(&n.app_name, "");
                    }
                }
                AppAction::NotifDismiss(id) => {
                    snap.notifications.retain(|n| n.id != id);
                    if island.notif_selected == Some(id) {
                        island.notif_selected = None;
                    }
                    bg.send(WorkerCommand::DismissNotif(id));
                    island.dirty = true;
                }
                AppAction::NotifClearAll => {
                    let max_id = snap.notifications.iter().map(|n| n.id).max().unwrap_or(0);
                    snap.notifications.clear();
                    island.notif_selected = None;
                    bg.send(WorkerCommand::ClearAllNotifs(max_id));
                    island.dirty = true;
                }
                AppAction::OpenWidgetGallery => {
                    widget_gallery.open_gallery();
                }
                AppAction::OpenWidgetInspector(id) => {
                    if let Some(item) = cfg_store.data.widgets.items.iter().find(|w| w.id == id) {
                        widget_gallery.open_inspector(item.clone());
                    }
                }
                AppAction::WidgetAdd {
                    kind,
                    size,
                    title,
                    subtitle,
                    glass_style,
                    accent,
                } => {
                    let id = format!(
                        "w-{}",
                        chrono::Local::now().timestamp_millis() % 1_000_000_000
                    );
                    cfg_store.data.widgets.enabled = true;
                    cfg_store.data.widgets.items.push(WidgetItemConfig {
                        id,
                        kind,
                        size,
                        title,
                        subtitle,
                        checked_mask: 0,
                        glass_style,
                        accent,
                        ..Default::default()
                    });
                    let _ = cfg_store.save();
                    widgets.dirty = true;
                }
                AppAction::WidgetUpdate(updated) => {
                    if let Some(slot) = cfg_store
                        .data
                        .widgets
                        .items
                        .iter_mut()
                        .find(|w| w.id == updated.id)
                    {
                        *slot = updated;
                        let _ = cfg_store.save();
                        widgets.dirty = true;
                    }
                }
                AppAction::WidgetSetGlobalGlassStyle(style) => {
                    cfg_store.data.widgets.glass_style = style;
                    let _ = cfg_store.save();
                    widgets.dirty = true;
                    settings_view.dirty = true;
                    widget_gallery.dirty = true;
                }
                AppAction::WidgetResetLayout => {
                    for w in &mut cfg_store.data.widgets.items {
                        w.x = None;
                        w.y = None;
                    }
                    let _ = cfg_store.save();
                    widgets.dirty = true;
                    settings_view.set_hint("已重置桌面小组件默认布局");
                }
                AppAction::WidgetRemove(id) => {
                    cfg_store.data.widgets.items.retain(|w| w.id != id);
                    let _ = cfg_store.save();
                    widgets.dirty = true;
                }
                AppAction::WidgetMove { id, delta } => {
                    if let Some(pos) = cfg_store.data.widgets.items.iter().position(|w| w.id == id)
                    {
                        let new_pos = (pos as i32 + delta)
                            .clamp(0, cfg_store.data.widgets.items.len().saturating_sub(1) as i32)
                            as usize;
                        if new_pos != pos {
                            let item = cfg_store.data.widgets.items.remove(pos);
                            cfg_store.data.widgets.items.insert(new_pos, item);
                            let _ = cfg_store.save();
                            widgets.dirty = true;
                        }
                    }
                }
                AppAction::WidgetToggleSize(id) => {
                    if let Some(w) = cfg_store.data.widgets.items.iter_mut().find(|w| w.id == id) {
                        w.size = if w.size == "wide" {
                            "small".into()
                        } else {
                            "wide".into()
                        };
                        let _ = cfg_store.save();
                        widgets.dirty = true;
                    }
                }
                AppAction::WidgetToggleTodo { id, bit } => {
                    if let Some(w) = cfg_store.data.widgets.items.iter_mut().find(|w| w.id == id) {
                        w.checked_mask ^= 1u32 << bit;
                        let _ = cfg_store.save();
                        widgets.dirty = true;
                    }
                }
                AppAction::ToggleDarkMode => {
                    set_os_dark_mode(!snap.dark_mode_os);
                    snap.dark_mode_os = !snap.dark_mode_os;
                    island.dirty = true;
                    widgets.dirty = true;
                }
                AppAction::ToggleNightShift => {
                    cfg_store.data.night_shift.enabled = !cfg_store.data.night_shift.enabled;
                    set_night_shift(
                        cfg_store.data.night_shift.enabled,
                        cfg_store.data.night_shift.warmth,
                    );
                    let _ = cfg_store.save();
                    island.dirty = true;
                }
                AppAction::ToggleKeepAwake => {
                    keep_awake = !keep_awake;
                    set_keep_awake(keep_awake);
                    snap.keep_awake = keep_awake;
                    island.dirty = true;
                }
                AppAction::ToggleDnd => {
                    cfg_store.data.notifications.dnd = !cfg_store.data.notifications.dnd;
                    let _ = cfg_store.save();
                    island.dirty = true;
                }
                AppAction::ToggleDesktopIcons => {
                    let next = !snap.desktop_icons_visible;
                    set_desktop_icons_visible(next);
                    snap.desktop_icons_visible = next;
                    island.dirty = true;
                }
                AppAction::OpenSettings => {
                    island.close_launchpad();
                    island.expanded = false;
                    island.dirty = true;
                    settings_view.open_panel();
                }
                AppAction::ToggleOsdEnabled => {
                    cfg_store.data.osd.enabled = !cfg_store.data.osd.enabled;
                    let _ = cfg_store.save();
                    bg.send(WorkerCommand::UpdateConfig(Box::new(cfg_store.data.clone())));
                    settings_view.dirty = true;
                }
                AppAction::ToggleInputStatusOsd => {
                    cfg_store.data.osd.input_status_enabled = !cfg_store.data.osd.input_status_enabled;
                    let _ = cfg_store.save();
                    bg.send(WorkerCommand::UpdateConfig(Box::new(cfg_store.data.clone())));
                    settings_view.dirty = true;
                }
                AppAction::ToggleBtResident => {
                    cfg_store.data.bluetooth.resident_enabled = !cfg_store.data.bluetooth.resident_enabled;
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::ToggleResidentHoverReveal => {
                    cfg_store.data.island.resident_hover_reveal =
                        !cfg_store.data.island.resident_hover_reveal;
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::CycleBtMaxResident => {
                    cfg_store.data.bluetooth.max_resident = match cfg_store.data.bluetooth.max_resident {
                        1 => 2,
                        2 => 3,
                        _ => 1,
                    };
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::BtTogglePin(id) => {
                    let pins = &mut cfg_store.data.bluetooth.pinned_ids;
                    if let Some(pos) = pins.iter().position(|p| p == &id) {
                        pins.remove(pos);
                    } else {
                        pins.push(id);
                    }
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::ToggleWeatherResident => {
                    cfg_store.data.weather.resident_enabled = !cfg_store.data.weather.resident_enabled;
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::SetWeatherCity(city) => {
                    cfg_store.data.weather.city = city.clone();
                    let _ = cfg_store.save();
                    bg.send(WorkerCommand::UpdateConfig(Box::new(cfg_store.data.clone())));
                    bg.send(WorkerCommand::RefreshWeather(city));
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::RefreshWeather => {
                    bg.send(WorkerCommand::RefreshWeather(cfg_store.data.weather.city.clone()));
                    settings_view.set_hint("正在刷新天气…");
                }
                AppAction::AgentCliScan => {
                    let scanned = moonisle_win32::agent_cli::scan_agent_clis(&cfg_store.data.agent_cli.items);
                    let found_count = scanned.iter().filter(|i| i.detected).count();
                    if cfg_store.data.agent_cli.default_id.is_empty()
                        || !scanned.iter().any(|i| i.id == cfg_store.data.agent_cli.default_id && i.detected)
                    {
                        if let Some(p) = scanned
                            .iter()
                            .find(|i| i.id == "opencode" && i.detected)
                            .or_else(|| scanned.iter().find(|i| i.detected))
                        {
                            cfg_store.data.agent_cli.default_id = p.id.clone();
                        }
                    }
                    cfg_store.data.agent_cli.items = scanned;
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.set_hint(format!("扫描完成：检测到 {found_count} 个 Agent CLI"));
                }
                AppAction::AgentCliLaunch(id) => {
                    if let Some(item) = cfg_store.data.agent_cli.items.iter().find(|i| i.id == id).cloned() {
                        match moonisle_win32::agent_cli::launch_agent_cli(&item, &cfg_store.data.agent_cli) {
                            Ok(()) => {
                                island.expanded = false;
                                island.dirty = true;
                                settings_view.set_hint(format!("已启动 {}", item.name));
                            }
                            Err(e) => settings_view.set_hint(e.to_string()),
                        }
                    }
                }
                AppAction::AgentCliLaunchDefault => {
                    let target = cfg_store
                        .data
                        .agent_cli
                        .items
                        .iter()
                        .find(|i| i.id == cfg_store.data.agent_cli.default_id && i.detected)
                        .or_else(|| cfg_store.data.agent_cli.items.iter().find(|i| i.enabled && i.detected))
                        .cloned();
                    if let Some(item) = target {
                        match moonisle_win32::agent_cli::launch_agent_cli(&item, &cfg_store.data.agent_cli) {
                            Ok(()) => {
                                island.expanded = false;
                                island.dirty = true;
                                settings_view.set_hint(format!("已启动 {}", item.name));
                            }
                            Err(e) => settings_view.set_hint(e.to_string()),
                        }
                    } else {
                        settings_view.set_hint("未检测到可用 CLI，请先扫描本机");
                    }
                }
                AppAction::AgentCliSetDefault(id) => {
                    cfg_store.data.agent_cli.default_id = id;
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::AgentCliToggleEnabled(id) => {
                    if let Some(item) = cfg_store.data.agent_cli.items.iter_mut().find(|i| i.id == id) {
                        item.enabled = !item.enabled;
                        let _ = cfg_store.save();
                        island.dirty = true;
                        settings_view.dirty = true;
                    }
                }
                AppAction::AgentCliSetTerminal(term) => {
                    cfg_store.data.agent_cli.terminal = term;
                    let _ = cfg_store.save();
                    settings_view.dirty = true;
                }
                AppAction::AgentCliPickWorkdir => {
                    if let Some(dir) = moonisle_win32::agent_cli::pick_folder_dialog("选择 Agent CLI 默认工作目录") {
                        cfg_store.data.agent_cli.default_workdir = dir.clone();
                        let _ = cfg_store.save();
                        settings_view.set_hint(format!("默认工作目录：{dir}"));
                        island.dirty = true;
                    }
                }
                AppAction::AgentCliOpenConfig => {
                    let cfg_file = moonisle_data_dir().join("config.json");
                    let _ = shell_open(&cfg_file.to_string_lossy(), "");
                }
                AppAction::ToggleSuppressNativeOsd => {
                    cfg_store.data.osd.replace_native = !cfg_store.data.osd.replace_native;
                    suppress_win10_native_osd(cfg_store.data.osd.replace_native);
                    bg.send(WorkerCommand::SuppressOsd(cfg_store.data.osd.replace_native));
                    let _ = cfg_store.save();
                    settings_view.set_hint(if cfg_store.data.osd.replace_native {
                        "已开启：屏蔽 Windows 原生音量/亮度弹窗"
                    } else {
                        "已恢复 Windows 原生音量/亮度弹窗"
                    });
                }
                AppAction::ToggleSuppressMdfOsd => {
                    cfg_store.data.osd.suppress_mydockfinder_osd =
                        !cfg_store.data.osd.suppress_mydockfinder_osd;
                    let disable = cfg_store.data.osd.suppress_mydockfinder_osd;
                    if let Some(prev) = set_mydockfinder_osd_disabled(
                        disable,
                        cfg_store.data.osd.mydockfinder_prev_mediatype.as_deref(),
                    ) {
                        cfg_store.data.osd.mydockfinder_prev_mediatype = Some(prev);
                    }
                    let _ = cfg_store.save();
                    settings_view.refresh_env();
                    settings_view.set_hint(if disable {
                        "已写入 MyDockFinder mediatype=0，点「重启 MyDockFinder」即可立即生效"
                    } else {
                        "已恢复 MyDockFinder 音量/亮度提示配置，重启后生效"
                    });
                }
                AppAction::RestartMyDockFinder => {
                    let ok = restart_mydockfinder();
                    settings_view.refresh_env();
                    settings_view.set_hint(if ok {
                        "已重启 MyDockFinder，新配置已生效"
                    } else {
                        "未找到 MyDockFinder 可执行程序"
                    });
                }
                AppAction::RestoreMinimizedWindow(hwnd) => {
                    focus_window(hwnd);
                    island.remove_minimized_window(hwnd);
                    island.expanded = false;
                    island.dirty = true;
                }
                AppAction::CloseMinimizedWindow(hwnd) => {
                    close_window(hwnd);
                    island.remove_minimized_window(hwnd);
                }
                AppAction::RestoreAllMinimizedWindows => {
                    let all: Vec<isize> = island.minimized_windows.iter().map(|w| w.hwnd).collect();
                    for hwnd in all {
                        focus_window(hwnd);
                    }
                    island.minimized_windows.clear();
                    island.expanded = false;
                    island.dirty = true;
                }
                AppAction::ToggleMinimizeToIsland => {
                    cfg_store.data.island.minimize_to_island =
                        !cfg_store.data.island.minimize_to_island;
                    let _ = cfg_store.save();
                    if !cfg_store.data.island.minimize_to_island {
                        island.minimized_windows.clear();
                        island.dirty = true;
                    }
                    settings_view.dirty = true;
                }
                AppAction::ToggleIslandShadow => {
                    cfg_store.data.island.show_shadow = !cfg_store.data.island.show_shadow;
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::SetIslandPlacement(place) => {
                    cfg_store.data.island.placement = place;
                    let _ = cfg_store.save();
                    bg.send(WorkerCommand::UpdateConfig(Box::new(cfg_store.data.clone())));
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::SetThemeMode(mode) => {
                    cfg_store.data.theme = mode;
                    let _ = cfg_store.save();
                    island.dirty = true;
                    widgets.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::ToggleWidgetsEnabled => {
                    cfg_store.data.widgets.enabled = !cfg_store.data.widgets.enabled;
                    let _ = cfg_store.save();
                    widgets.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::PowerAction(act) => power_action(act),
                AppAction::ToggleLaunchpad => island.toggle_launchpad(),
                AppAction::LaunchpadTogglePin(path) => {
                    let pinned = &mut cfg_store.data.launchpad.pinned;
                    if let Some(i) = pinned.iter().position(|p| p.eq_ignore_ascii_case(&path)) { pinned.remove(i); }
                    else { pinned.push(path); }
                    let _ = cfg_store.save();
                    island.dirty = true;
                }
                AppAction::LaunchpadLaunch(path) => {
                    let _ = moonisle_win32::app_index::launch_app(&path);
                    let recent = &mut cfg_store.data.launchpad.recent;
                    recent.retain(|p| !p.eq_ignore_ascii_case(&path));
                    recent.insert(0, path);
                    recent.truncate(12);
                    let _ = cfg_store.save();
                }
                AppAction::LaunchpadAddFiles(paths) => {
                    if moonisle_win32::app_index::add_dropped_shortcuts(&paths) > 0 {
                        island.reload_launchpad_apps();
                    }
                }
                AppAction::LaunchpadPickAddFiles => {
                    let picked = moonisle_win32::app_index::pick_app_files_dialog();
                    if !picked.is_empty() && moonisle_win32::app_index::add_dropped_shortcuts(&picked) > 0 {
                        island.reload_launchpad_apps();
                        settings_view.set_hint(format!("已添加 {} 个应用到启动台", picked.len()));
                    }
                }
                AppAction::LaunchpadSetGrid { cols, rows } => {
                    cfg_store.data.launchpad.columns = cols.clamp(4, 9);
                    cfg_store.data.launchpad.rows = rows.clamp(3, 6);
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::LaunchpadSetIconSize(sz) => {
                    cfg_store.data.launchpad.icon_size = sz.clamp(38.0, 64.0);
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::LaunchpadToggleHideNames => {
                    cfg_store.data.launchpad.hide_app_names = !cfg_store.data.launchpad.hide_app_names;
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::LaunchpadReorder { from_path, to_path } => {
                    let mut order = island.current_launchpad_ordered_paths(&cfg_store.data);
                    if let (Some(fi), Some(ti)) = (
                        order.iter().position(|p| p.eq_ignore_ascii_case(&from_path)),
                        order.iter().position(|p| p.eq_ignore_ascii_case(&to_path)),
                    ) {
                        if fi != ti {
                            let item = order.remove(fi);
                            order.insert(ti, item);
                            cfg_store.data.launchpad.custom_order = order;
                            let _ = cfg_store.save();
                            island.dirty = true;
                            settings_view.dirty = true;
                        }
                    }
                }
                AppAction::LaunchpadHideOrRemove(path) => {
                    let hidden = &mut cfg_store.data.launchpad.hidden;
                    if let Some(pos) = hidden.iter().position(|h| h.eq_ignore_ascii_case(&path)) {
                        hidden.remove(pos);
                    } else if moonisle_win32::app_index::remove_custom_entry(&path) {
                        cfg_store.data.launchpad.custom_order.retain(|p| !p.eq_ignore_ascii_case(&path));
                        island.reload_launchpad_apps();
                    } else {
                        hidden.push(path);
                    }
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.dirty = true;
                }
                AppAction::LaunchpadRestoreHidden => {
                    cfg_store.data.launchpad.hidden.clear();
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.set_hint("已恢复全部隐藏的启动台应用");
                }
                AppAction::LaunchpadSyncDockOrder => {
                    cfg_store.data.launchpad.custom_order.clear();
                    cfg_store.data.launchpad.sync_mydockfinder = true;
                    let _ = cfg_store.save();
                    island.reload_launchpad_apps_with_cfg(&cfg_store.data);
                    settings_view.set_hint("已同步 MyDockFinder 启动台排序");
                }
                AppAction::LaunchpadSetSourceMode(mode) => {
                    cfg_store.data.launchpad.source_mode = mode;
                    let _ = cfg_store.save();
                    island.reload_launchpad_apps_with_cfg(&cfg_store.data);
                    settings_view.dirty = true;
                }
                AppAction::LaunchpadToggleSyncMdf => {
                    cfg_store.data.launchpad.sync_mydockfinder =
                        !cfg_store.data.launchpad.sync_mydockfinder;
                    let _ = cfg_store.save();
                    island.reload_launchpad_apps_with_cfg(&cfg_store.data);
                    settings_view.set_hint(if cfg_store.data.launchpad.sync_mydockfinder {
                        "已开启：启动台同步 MyDockFinder 应用与排序"
                    } else {
                        "已切换：启动台使用月屿独立应用来源"
                    });
                }
                AppAction::LaunchpadResetOrder => {
                    cfg_store.data.launchpad.custom_order.clear();
                    let _ = cfg_store.save();
                    island.dirty = true;
                    settings_view.set_hint("已恢复启动台默认排序");
                }
                AppAction::LaunchpadAddCatalogApp { name, path } => {
                    if moonisle_win32::app_index::add_catalog_entry(&name, &path) {
                        island.reload_launchpad_apps_with_cfg(&cfg_store.data);
                    }
                }
                AppAction::SaveConfig => {
                    let _ = cfg_store.save();
                }
                AppAction::ToggleStageWall
                | AppAction::StartColorPicker => {}
            }
        }

        // Tick 180Hz spring animations & 1s clock tick for widgets
        let now = Instant::now();
        let dt = now.duration_since(last_frame).as_secs_f32().clamp(0.001, 0.05);
        last_frame = now;

        let cur_sec = chrono::Local::now().timestamp();
        if cur_sec != last_clock_sec {
            last_clock_sec = cur_sec;
            if cfg_store.data.widgets.enabled {
                widgets.dirty = true;
            }
        }

        let (flight_animating, arrivals) = minimize_flight.tick(dt);
        for arrival in arrivals {
            island.trigger_minimize_hud(&arrival.app_name, &arrival.icon_key);
        }
        let any_animating = island.tick(dt, &cfg_store.data, &snap) || flight_animating;

        let dark_effective = match cfg_store.data.theme.as_str() {
            "dark" => true,
            "light" => false,
            _ => snap.dark_mode_os,
        };
        let theme = Theme::for_mode(dark_effective);

        let mut rendered_any = false;
        if minimize_flight.render(&gpu) {
            rendered_any = true;
        }
        if island.dirty {
            island.render(&gpu, &cfg_store.data, &snap, &theme);
            rendered_any = true;
        }
        if widgets.dirty {
            widgets.render(&gpu, &cfg_store.data, &snap, &theme);
            rendered_any = true;
        }
        if widget_gallery.dirty {
            widget_gallery.render(&gpu, &cfg_store.data, &snap, &theme);
            rendered_any = true;
        }
        if settings_view.dirty {
            settings_view.render(&gpu, &cfg_store.data, &theme);
            rendered_any = true;
        }
        if rendered_any {
            gpu.commit_composition();
        }

        if !trimmed_after_boot && boot_at.elapsed() >= Duration::from_millis(1200) {
            trimmed_after_boot = true;
            gpu.trim_gpu_memory();
            trim_self_working_set();
        }
        if !any_animating && last_periodic_trim.elapsed() >= Duration::from_secs(180) {
            last_periodic_trim = now;
            gpu.trim_gpu_memory();
            trim_self_working_set();
        }

        unsafe {
            if any_animating {
                let _ = DwmFlush();
            } else {
                let _ = MsgWaitForMultipleObjects(None, false, 16, QS_ALLINPUT);
            }
        }
    }

    let _ = cfg_store.save();
    Ok(())
}

fn pick_newly_connected_bt<'a>(
    prev: &std::collections::HashSet<String>,
    devices: &'a [moonisle_core::state::BluetoothDeviceInfo],
) -> Option<&'a moonisle_core::state::BluetoothDeviceInfo> {
    let mut first: Option<&moonisle_core::state::BluetoothDeviceInfo> = None;
    for d in devices {
        if d.connected && !prev.contains(&d.id) {
            if d.battery.is_some() {
                return Some(d);
            }
            if first.is_none() {
                first = Some(d);
            }
        }
    }
    first
}

unsafe fn TranslateMessage_safe(msg: &MSG) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::TranslateMessage(msg).as_bool() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonisle_core::state::{BluetoothDeviceInfo, BtDeviceKind};

    fn dev(id: &str, name: &str, connected: bool, battery: Option<u8>) -> BluetoothDeviceInfo {
        BluetoothDeviceInfo {
            id: id.into(),
            name: name.into(),
            kind: BtDeviceKind::Earbuds,
            battery,
            charging: None,
            connected,
            source: String::new(),
        }
    }

    #[test]
    fn pick_newly_connected_bt_prefers_battery_and_handles_reconnect() {
        let mut prev = std::collections::HashSet::new();
        prev.insert("a".into());

        // Already connected device does not trigger.
        let list_same = vec![dev("a", "Mouse", true, Some(80))];
        assert!(pick_newly_connected_bt(&prev, &list_same).is_none());

        // Prefers newly connected device that already reports battery.
        let list_new = vec![
            dev("a", "Mouse", true, Some(80)),
            dev("b", "Speaker", true, None),
            dev("c", "AirPods", true, Some(65)),
        ];
        assert_eq!(pick_newly_connected_bt(&prev, &list_new).map(|d| d.id.as_str()), Some("c"));

        // Falls back to first newly connected device without battery.
        let list_nobat = vec![dev("b", "Speaker", true, None)];
        assert_eq!(pick_newly_connected_bt(&prev, &list_nobat).map(|d| d.id.as_str()), Some("b"));

        // Disconnect removes it from prev; reconnecting triggers again.
        let empty_prev = std::collections::HashSet::new();
        assert_eq!(pick_newly_connected_bt(&empty_prev, &list_same).map(|d| d.id.as_str()), Some("a"));
    }
}
