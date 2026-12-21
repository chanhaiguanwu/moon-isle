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
use moonisle_win32::windows::{
    get_cursor_pos, get_primary_monitor_rects, is_any_mouse_button_down, power_action,
    set_desktop_icons_visible, set_keep_awake, set_night_shift,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use views::island::DynamicIslandView;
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
        append(CMD_OPEN_SETTINGS, "月屿偏好设置...", false);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        append(CMD_PLACE_TOP, "位置：顶部贴边", placement != "below");
        append(CMD_PLACE_BELOW, "位置：菜单栏下方", placement == "below");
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

    let gpu = GpuDevice::new()?;
    let (mon_rect, _) = get_primary_monitor_rects();
    let screen_w = mon_rect.width().max(1280);
    let screen_h = mon_rect.height().max(720);

    let mut island = DynamicIslandView::new(screen_w, screen_h)?;
    let mut widgets = WidgetsView::new(screen_w, &cfg_store.data)?;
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
            && (island.expanded || (island.launchpad_open && !island.launchpad_customizing))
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
                if let Some(cmd) = show_tray_menu(
                    island.win.hwnd(),
                    island.expanded,
                    &cfg_store.data.island.placement,
                    cfg_store.data.widgets.enabled,
                ) {
                    match cmd {
                        CMD_TOGGLE_ISLAND => {
                            island.expanded = !island.expanded;
                            island.dirty = true;
                        }
                        CMD_TOGGLE_LAUNCHPAD => {
                            island.toggle_launchpad();
                        }
                        CMD_OPEN_SETTINGS => {
                            settings_view.open_panel();
                        }
                        CMD_PLACE_TOP => {
                            cfg_store.data.island.placement = "top".into();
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
                        CMD_TOGGLE_WIDGETS => {
                            cfg_store.data.widgets.enabled = !cfg_store.data.widgets.enabled;
                            let _ = cfg_store.save();
                            widgets.dirty = true;
                        }
                        CMD_OPEN_GALLERY => {
                            widget_gallery.open = true;
                            widget_gallery.dirty = true;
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
                    widget_gallery.open = true;
                    widget_gallery.dirty = true;
                }
                AppAction::WidgetAdd {
                    kind,
                    size,
                    title,
                    subtitle,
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
                    });
                    let _ = cfg_store.save();
                    widgets.dirty = true;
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
                    settings_view.set_hint(if disable {
                        "已写入 MyDockFinder mediatype=0，点「重启 MyDockFinder」即可立即生效"
                    } else {
                        "已恢复 MyDockFinder 音量/亮度提示配置，重启后生效"
                    });
                }
                AppAction::RestartMyDockFinder => {
                    let ok = restart_mydockfinder();
                    settings_view.set_hint(if ok {
                        "已重启 MyDockFinder，新配置已生效"
                    } else {
                        "未找到 MyDockFinder 可执行程序"
                    });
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
                    island.reload_launchpad_apps();
                    settings_view.set_hint("已同步 MyDockFinder 启动台排序");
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

        let any_animating = island.tick(dt, &cfg_store.data, &snap);

        let dark_effective = match cfg_store.data.theme.as_str() {
            "dark" => true,
            "light" => false,
            _ => snap.dark_mode_os,
        };
        let theme = Theme::for_mode(dark_effective);

        let mut rendered_any = false;
        if island.dirty {
            island.render(&gpu, &cfg_store.data, &snap, &theme);
            rendered_any = true;
        }
        if widgets.dirty {
            widgets.render(&gpu, &cfg_store.data, &snap, &theme);
            rendered_any = true;
        }
        if widget_gallery.dirty {
            widget_gallery.render(&gpu, &snap, &theme);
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

unsafe fn TranslateMessage_safe(msg: &MSG) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::TranslateMessage(msg).as_bool() }
}
