use crate::util::{
    friendly_app_name, from_wide_slice, get_current_wallpaper_path, hwnd_from_isize, hwnd_to_isize,
    is_os_dark_mode, set_os_dark_mode, to_wide,
};
use moonisle_core::config::OriginalSystemSnapshot;
use moonisle_core::dock_metrics::{evaluate_window_coverage, ScreenRect};
use moonisle_core::state::WindowInfo;
use std::collections::HashSet;
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, GetDC, GetMonitorInfoW, MonitorFromPoint, ReleaseDC, SetWindowRgn,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::ColorSystem::SetDeviceGammaRamp;
use windows::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};
use windows::Win32::System::Shutdown::{
    ExitWindowsEx, LockWorkStation, EWX_REBOOT, EWX_SHUTDOWN, SHTDN_REASON_MAJOR_OTHER,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, GetAsyncKeyState, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_D, VK_LBUTTON, VK_LWIN,
    VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, SHQueryUserNotificationState, ABE_BOTTOM, ABE_TOP, ABM_GETSTATE, ABM_NEW,
    ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumWindows, FindWindowExW,
    FindWindowW, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, PostMessageW, SendMessageTimeoutW, SetForegroundWindow,
    SetWindowPos, ShowWindow, ShowWindowAsync, SystemParametersInfoW, ASFW_ANY, GWL_EXSTYLE,
    GWL_STYLE, GW_OWNER, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST, SMTO_ABORTIFHUNG,
    SPIF_SENDCHANGE, SPI_SETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, WM_CLOSE, WM_COMMAND, WS_CAPTION,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapLayout {
    Left,
    Right,
    Top,
    Bottom,
    Center,
    Maximize,
}

#[derive(Debug, Clone)]
pub struct WindowScanResult {
    pub windows: Vec<WindowInfo>,
    pub active_hwnd: isize,
    pub active_app_name: String,
    pub active_window_title: String,
    pub fullscreen_active: bool,
    pub primary_has_maximized: bool,
    pub dock_overlapped: bool,
}

/// Lightweight foreground fullscreen check (zero window enumeration overhead!).
pub fn is_fullscreen_active() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut cls_buf = [0u16; 64];
        let cls_len = GetClassNameW(fg, &mut cls_buf);
        if cls_len > 0 {
            let cls = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
            if matches!(
                cls.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return false;
            }
        }
        let mut rect = RECT::default();
        if GetWindowRect(fg, &mut rect).is_err() {
            return false;
        }
        let (mon, _) = get_primary_monitor_rects();
        rect.left <= mon.left + 2
            && rect.top <= mon.top + 2
            && rect.right >= mon.right - 2
            && rect.bottom >= mon.bottom - 2
    }
}

pub fn get_primary_monitor_rects() -> (ScreenRect, ScreenRect) {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let mon = ScreenRect {
                left: mi.rcMonitor.left,
                top: mi.rcMonitor.top,
                right: mi.rcMonitor.right,
                bottom: mi.rcMonitor.bottom,
            };
            let work = ScreenRect {
                left: mi.rcWork.left,
                top: mi.rcWork.top,
                right: mi.rcWork.right,
                bottom: mi.rcWork.bottom,
            };
            return (mon, work);
        }
    }
    let fallback = ScreenRect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    (fallback, fallback)
}

fn query_exe_path(pid: u32) -> String {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if ok {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

fn get_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let n = GetWindowTextW(hwnd, &mut buf);
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        }
    }
}

fn get_window_class(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 128];
        let n = GetClassNameW(hwnd, &mut buf);
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        }
    }
}

fn is_cloaked(hwnd: HWND) -> bool {
    unsafe {
        let mut cloaked: u32 = 0;
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

pub fn scan_desktop_windows(
    own_hwnds: &HashSet<isize>,
    top_bar_h: i32,
    dock_zone_h: i32,
) -> WindowScanResult {
    let (mon_rect, _) = get_primary_monitor_rects();
    let self_pid = unsafe { GetCurrentProcessId() };
    let fg_hwnd = unsafe { GetForegroundWindow() };
    let fg_id = hwnd_to_isize(fg_hwnd);

    struct EnumCtx<'a> {
        self_pid: u32,
        own_hwnds: &'a HashSet<isize>,
        fg_id: isize,
        mon_rect: ScreenRect,
        top_bar_h: i32,
        dock_zone_h: i32,
        windows: Vec<WindowInfo>,
        primary_has_maximized: bool,
        dock_overlapped: bool,
        fullscreen_active: bool,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let ctx = &mut *(lparam.0 as *mut EnumCtx);
            let hid = hwnd_to_isize(hwnd);
            if ctx.own_hwnds.contains(&hid) || !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == ctx.self_pid {
                return BOOL(1);
            }

            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW.0) != 0 && (ex & WS_EX_APPWINDOW.0) == 0 {
                return BOOL(1);
            }
            if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
                if !owner.0.is_null() && (ex & WS_EX_APPWINDOW.0) == 0 {
                    return BOOL(1);
                }
            }
            if is_cloaked(hwnd) {
                return BOOL(1);
            }

            let cls = get_window_class(hwnd);
            if matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
                    | "ApplicationFrameInputSinkWindow"
            ) {
                return BOOL(1);
            }

            let title = get_window_title(hwnd);
            if title.is_empty() {
                return BOOL(1);
            }

            let minimized = IsIconic(hwnd).as_bool();
            let maximized = IsZoomed(hwnd).as_bool();
            let mut rc = RECT::default();
            let rect = if GetWindowRect(hwnd, &mut rc).is_ok() {
                Some(ScreenRect {
                    left: rc.left,
                    top: rc.top,
                    right: rc.right,
                    bottom: rc.bottom,
                })
            } else {
                None
            };

            if !minimized {
                if let Some(r) = rect {
                    let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
                    let is_borderless_full = (style & WS_CAPTION.0) == 0
                        && r.left <= ctx.mon_rect.left + 2
                        && r.top <= ctx.mon_rect.top + 2
                        && r.right >= ctx.mon_rect.right - 2
                        && r.bottom >= ctx.mon_rect.bottom - 2;
                    if is_borderless_full && hid == ctx.fg_id {
                        ctx.fullscreen_active = true;
                    }
                    let cov = evaluate_window_coverage(
                        r,
                        maximized,
                        ctx.mon_rect,
                        ctx.top_bar_h,
                        ctx.dock_zone_h,
                        None,
                    );
                    if cov.touches_top_maximized {
                        ctx.primary_has_maximized = true;
                    }
                    if cov.overlaps_dock {
                        ctx.dock_overlapped = true;
                    }
                }
            }

            let exe_path = query_exe_path(pid);
            let app_name = friendly_app_name(&exe_path, &title);

            ctx.windows.push(WindowInfo {
                hwnd: hid,
                pid,
                title,
                exe_path,
                app_name,
                minimized,
                maximized,
                rect,
                is_active: hid == ctx.fg_id,
            });
            BOOL(1)
        }
    }

    let mut ctx = EnumCtx {
        self_pid,
        own_hwnds,
        fg_id,
        mon_rect,
        top_bar_h,
        dock_zone_h,
        windows: Vec::with_capacity(32),
        primary_has_maximized: false,
        dock_overlapped: false,
        fullscreen_active: false,
    };

    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx as isize));

        // Only treat true exclusive D3D fullscreen games as fullscreen (NEVER QUNS_BUSY, which triggers falsely
        // on normal Win10 desktop/video/notification states and causes shell hide/show flickering!)
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_RUNNING_D3D_FULL_SCREEN {
                let fg_cls = get_window_class(fg_hwnd);
                if fg_cls != "Progman" && fg_cls != "WorkerW" && !own_hwnds.contains(&fg_id) {
                    ctx.fullscreen_active = true;
                }
            }
        }
    }

    let (active_app_name, active_window_title) = ctx
        .windows
        .iter()
        .find(|w| w.hwnd == fg_id)
        .map(|w| (w.app_name.clone(), w.title.clone()))
        .unwrap_or_else(|| ("访达".into(), String::new()));

    WindowScanResult {
        windows: ctx.windows,
        active_hwnd: fg_id,
        active_app_name,
        active_window_title,
        fullscreen_active: ctx.fullscreen_active,
        primary_has_maximized: ctx.primary_has_maximized,
        dock_overlapped: ctx.dock_overlapped,
    }
}

pub fn focus_window(hwnd_id: isize) {
    unsafe {
        let hwnd = hwnd_from_isize(hwnd_id);
        if !IsWindow(Some(hwnd)).as_bool() {
            return;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let fg = GetForegroundWindow();
        let fg_tid = GetWindowThreadProcessId(fg, None);
        let cur_tid = GetCurrentThreadId();
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
}

pub fn minimize_window(hwnd_id: isize) {
    unsafe {
        let hwnd = hwnd_from_isize(hwnd_id);
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_MINIMIZE);
        }
    }
}

pub fn close_window(hwnd_id: isize) {
    unsafe {
        let hwnd = hwnd_from_isize(hwnd_id);
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn send_window_to_bottom(hwnd_id: isize) {
    unsafe {
        let hwnd = hwnd_from_isize(hwnd_id);
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

pub fn toggle_pin_top(hwnd_id: isize) -> bool {
    unsafe {
        let hwnd = if hwnd_id != 0 {
            hwnd_from_isize(hwnd_id)
        } else {
            GetForegroundWindow()
        };
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let currently_top = (ex & WS_EX_TOPMOST.0) != 0;
        let after = if currently_top {
            HWND_NOTOPMOST
        } else {
            HWND_TOPMOST
        };
        let _ = SetWindowPos(
            hwnd,
            Some(after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        !currently_top
    }
}

pub fn position_window_rect(hwnd_id: isize, target: ScreenRect) {
    unsafe {
        let hwnd = hwnd_from_isize(hwnd_id);
        if !IsWindow(Some(hwnd)).as_bool() || IsHungAppWindow(hwnd).as_bool() {
            return;
        }
        if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        // Compensate DWM invisible shadow borders for pixel-flush snapping
        let mut raw = RECT::default();
        let mut ext = RECT::default();
        let (dl, dt, dr, db) = if GetWindowRect(hwnd, &mut raw).is_ok()
            && DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut ext as *mut RECT as *mut _,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok()
        {
            (
                ext.left - raw.left,
                ext.top - raw.top,
                raw.right - ext.right,
                raw.bottom - ext.bottom,
            )
        } else {
            (0, 0, 0, 0)
        };
        let x = target.left - dl;
        let y = target.top - dt;
        let w = (target.width() + dl + dr).max(160);
        let h = (target.height() + dt + db).max(120);
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

pub fn snap_foreground_window(layout: SnapLayout) {
    let hwnd = unsafe { GetForegroundWindow() };
    let hid = hwnd_to_isize(hwnd);
    if hid == 0 {
        return;
    }
    let (_, wa) = get_primary_monitor_rects();
    let w = wa.width();
    let h = wa.height();
    let rect = match layout {
        SnapLayout::Left => ScreenRect {
            left: wa.left,
            top: wa.top,
            right: wa.left + w / 2,
            bottom: wa.bottom,
        },
        SnapLayout::Right => ScreenRect {
            left: wa.left + w / 2,
            top: wa.top,
            right: wa.right,
            bottom: wa.bottom,
        },
        SnapLayout::Top => ScreenRect {
            left: wa.left,
            top: wa.top,
            right: wa.right,
            bottom: wa.top + h / 2,
        },
        SnapLayout::Bottom => ScreenRect {
            left: wa.left,
            top: wa.top + h / 2,
            right: wa.right,
            bottom: wa.bottom,
        },
        SnapLayout::Center => {
            let cw = ((w as f32) * 0.72).round() as i32;
            let ch = ((h as f32) * 0.78).round() as i32;
            let cx = wa.left + (w - cw) / 2;
            let cy = wa.top + (h - ch) / 2;
            ScreenRect {
                left: cx,
                top: cy,
                right: cx + cw,
                bottom: cy + ch,
            }
        }
        SnapLayout::Maximize => {
            unsafe {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
            return;
        }
    };
    position_window_rect(hid, rect);
}

pub fn get_taskbar_auto_hide() -> bool {
    unsafe {
        let cls = to_wide("Shell_TrayWnd");
        if let Ok(hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
            let mut abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: hwnd,
                ..Default::default()
            };
            let state = SHAppBarMessage(ABM_GETSTATE, &mut abd);
            return (state & ABS_AUTOHIDE as usize) != 0;
        }
    }
    false
}

unsafe fn set_taskbar_hwnd_visible(hwnd: HWND, show: bool) {
    unsafe {
        if hwnd.0.is_null() {
            return;
        }
        if show {
            let _ = SetWindowRgn(hwnd, None, true);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindowAsync(hwnd, SW_SHOW);
        } else {
            let rgn = CreateRectRgn(0, 0, 0, 0);
            if !rgn.is_invalid() {
                // Ownership of rgn transfers to Windows on success; zeros out the 2px Win10 auto-hide bar too!
                let _ = SetWindowRgn(hwnd, Some(rgn), true);
            }
            let _ = ShowWindowAsync(hwnd, SW_HIDE);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn toggle_start_buttons(show: bool) {
    unsafe {
        let btn_cls = to_wide("Button");
        for title in ["Start", "开始"] {
            let t = to_wide(title);
            if let Ok(h) = FindWindowW(PCWSTR(btn_cls.as_ptr()), PCWSTR(t.as_ptr())) {
                if !h.0.is_null() {
                    set_taskbar_hwnd_visible(h, show);
                }
            }
        }
    }
}

/// Fast periodic enforcement when `taskbar.mode == "hidden"` so Win10 Explorer can NEVER
/// resurface the 2px bottom trigger line or slide the taskbar back up when hovering the Dock.
/// Returns `true` if Explorer had resurfaced a taskbar window and we re-hid it.
pub fn ensure_taskbar_hidden() -> bool {
    let mut rehid = false;
    unsafe {
        let cls = to_wide("Shell_TrayWnd");
        if let Ok(hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
            if !hwnd.0.is_null() && IsWindowVisible(hwnd).as_bool() {
                set_taskbar_hwnd_visible(hwnd, false);
                rehid = true;
            }
        }
        let sec_cls = to_wide("Shell_SecondaryTrayWnd");
        let mut after = HWND::default();
        loop {
            match FindWindowExW(None, Some(after), PCWSTR(sec_cls.as_ptr()), PCWSTR::null()) {
                Ok(h) if !h.0.is_null() => {
                    if IsWindowVisible(h).as_bool() {
                        set_taskbar_hwnd_visible(h, false);
                        rehid = true;
                    }
                    after = h;
                }
                _ => break,
            }
        }
        toggle_start_buttons(false);
    }
    rehid
}

pub fn set_taskbar_mode(mode: &str) {
    unsafe {
        let cls = to_wide("Shell_TrayWnd");
        let Ok(hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) else {
            return;
        };
        if hwnd.0.is_null() {
            return;
        }
        match mode {
            "hidden" => {
                // 1. Set ABS_AUTOHIDE first so Explorer releases the bottom 40px work area cleanly
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    hWnd: hwnd,
                    lParam: LPARAM(ABS_AUTOHIDE as isize),
                    ..Default::default()
                };
                SHAppBarMessage(ABM_SETSTATE, &mut abd);
                // 2. Apply 0x0 clip region + SW_HIDE across primary, secondary taskbars & Win10 Start button
                set_taskbar_hwnd_visible(hwnd, false);
                toggle_secondary_taskbars(false);
                toggle_start_buttons(false);
                // 3. Re-enforce once after 180ms to squash Explorer's async post-ABM_SETSTATE bounce
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(180));
                    ensure_taskbar_hidden();
                });
            }
            "autohide" => {
                set_taskbar_hwnd_visible(hwnd, true);
                toggle_secondary_taskbars(true);
                toggle_start_buttons(true);
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    hWnd: hwnd,
                    lParam: LPARAM(ABS_AUTOHIDE as isize),
                    ..Default::default()
                };
                SHAppBarMessage(ABM_SETSTATE, &mut abd);
            }
            _ => {
                set_taskbar_hwnd_visible(hwnd, true);
                toggle_secondary_taskbars(true);
                toggle_start_buttons(true);
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    hWnd: hwnd,
                    lParam: LPARAM(0),
                    ..Default::default()
                };
                SHAppBarMessage(ABM_SETSTATE, &mut abd);
            }
        }
    }
}

fn toggle_secondary_taskbars(show: bool) {
    unsafe {
        let cls = to_wide("Shell_SecondaryTrayWnd");
        let mut after = HWND::default();
        loop {
            match FindWindowExW(None, Some(after), PCWSTR(cls.as_ptr()), PCWSTR::null()) {
                Ok(h) if !h.0.is_null() => {
                    set_taskbar_hwnd_visible(h, show);
                    after = h;
                }
                _ => break,
            }
        }
    }
}

pub fn register_appbar(hwnd_id: isize, top: bool, thickness: i32) {
    let (mon, _) = get_primary_monitor_rects();
    unsafe {
        let hwnd = hwnd_from_isize(hwnd_id);
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            uEdge: if top { ABE_TOP } else { ABE_BOTTOM },
            rc: if top {
                RECT {
                    left: mon.left,
                    top: mon.top,
                    right: mon.right,
                    bottom: mon.top + thickness,
                }
            } else {
                RECT {
                    left: mon.left,
                    top: mon.bottom - thickness,
                    right: mon.right,
                    bottom: mon.bottom,
                }
            },
            ..Default::default()
        };
        SHAppBarMessage(ABM_NEW, &mut abd);
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        if top {
            abd.rc.bottom = abd.rc.top + thickness;
        } else {
            abd.rc.top = abd.rc.bottom - thickness;
        }
        SHAppBarMessage(ABM_SETPOS, &mut abd);
    }
}

pub fn unregister_appbar(hwnd_id: isize) {
    unsafe {
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd_from_isize(hwnd_id),
            ..Default::default()
        };
        SHAppBarMessage(ABM_REMOVE, &mut abd);
    }
}

pub fn set_night_shift(enabled: bool, warmth_pct: u8) {
    unsafe {
        let w = if enabled {
            (warmth_pct.clamp(0, 100) as f32) / 100.0
        } else {
            0.0
        };
        // Smooth warm amber curve matching macOS Night Shift
        let r_scale = 1.0f32;
        let g_scale = 1.0 - 0.22 * w;
        let b_scale = 1.0 - 0.56 * w;

        let mut ramp = [[0u16; 256]; 3];
        for i in 0..256 {
            let base = (i * 257) as f32;
            ramp[0][i] = (base * r_scale).clamp(0.0, 65535.0) as u16;
            ramp[1][i] = (base * g_scale).clamp(0.0, 65535.0) as u16;
            ramp[2][i] = (base * b_scale).clamp(0.0, 65535.0) as u16;
        }
        let hdc = GetDC(None);
        if !hdc.is_invalid() {
            let _ = SetDeviceGammaRamp(hdc, ramp.as_ptr() as *const _);
            ReleaseDC(None, hdc);
        }
    }
}

fn find_desktop_defview() -> Option<HWND> {
    unsafe {
        let progman_cls = to_wide("Progman");
        let defview_cls = to_wide("SHELLDLL_DefView");
        if let Ok(pm) = FindWindowW(PCWSTR(progman_cls.as_ptr()), PCWSTR::null()) {
            if let Ok(dv) = FindWindowExW(Some(pm), None, PCWSTR(defview_cls.as_ptr()), PCWSTR::null()) {
                if !dv.0.is_null() {
                    return Some(dv);
                }
            }
        }
        let worker_cls = to_wide("WorkerW");
        let mut after = HWND::default();
        loop {
            match FindWindowExW(None, Some(after), PCWSTR(worker_cls.as_ptr()), PCWSTR::null()) {
                Ok(w) if !w.0.is_null() => {
                    if let Ok(dv) = FindWindowExW(Some(w), None, PCWSTR(defview_cls.as_ptr()), PCWSTR::null()) {
                        if !dv.0.is_null() {
                            return Some(dv);
                        }
                    }
                    after = w;
                }
                _ => break,
            }
        }
    }
    None
}

pub fn get_desktop_icons_visible() -> bool {
    unsafe {
        if let Some(dv) = find_desktop_defview() {
            let lv_cls = to_wide("SysListView32");
            if let Ok(lv) = FindWindowExW(Some(dv), None, PCWSTR(lv_cls.as_ptr()), PCWSTR::null()) {
                if !lv.0.is_null() {
                    return IsWindowVisible(lv).as_bool();
                }
            }
        }
    }
    true
}

pub fn set_desktop_icons_visible(visible: bool) {
    if get_desktop_icons_visible() == visible {
        return;
    }
    unsafe {
        if let Some(dv) = find_desktop_defview() {
            let mut _res = 0usize;
            let _ = SendMessageTimeoutW(
                dv,
                WM_COMMAND,
                WPARAM(0x7402),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                400,
                Some(&mut _res),
            );
        }
    }
}

pub fn set_keep_awake(enabled: bool) {
    unsafe {
        let flags = if enabled {
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
        } else {
            ES_CONTINUOUS
        };
        SetThreadExecutionState(flags);
    }
}

pub fn show_desktop() {
    unsafe {
        keybd_event(VK_LWIN.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(VK_D.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(VK_D.0 as u8, 0, KEYEVENTF_KEYUP, 0);
        keybd_event(VK_LWIN.0 as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

pub fn power_action(action: &str) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    unsafe {
        match action {
            "lock" => {
                let _ = LockWorkStation();
            }
            "sleep" => {
                crate::util::shell_open("rundll32.exe", "powrprof.dll,SetSuspendState 0,1,0");
            }
            "restart" => {
                if std::process::Command::new("shutdown.exe")
                    .args(["/r", "/t", "0"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .is_err()
                {
                    let _ = ExitWindowsEx(EWX_REBOOT, SHTDN_REASON_MAJOR_OTHER);
                }
            }
            "shutdown" => {
                if std::process::Command::new("shutdown.exe")
                    .args(["/s", "/t", "0"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .is_err()
                {
                    let _ = ExitWindowsEx(EWX_SHUTDOWN, SHTDN_REASON_MAJOR_OTHER);
                }
            }
            _ => {}
        }
    }
}

/// Returns `true` if left, right, or middle mouse button is currently held down globally.
pub fn is_any_mouse_button_down() -> bool {
    unsafe {
        ((GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16) & 0x8000) != 0
            || ((GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16) & 0x8000) != 0
            || ((GetAsyncKeyState(VK_MBUTTON.0 as i32) as u16) & 0x8000) != 0
    }
}

pub fn get_current_username() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "用户".into())
}

pub fn snapshot_original_system_state() -> OriginalSystemSnapshot {
    let taskbar_visible = unsafe {
        let cls = to_wide("Shell_TrayWnd");
        FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null())
            .map(|h| IsWindowVisible(h).as_bool())
            .unwrap_or(true)
    };
    OriginalSystemSnapshot {
        taskbar_auto_hide: get_taskbar_auto_hide(),
        taskbar_visible,
        dark_mode: is_os_dark_mode(),
        desktop_icons_visible: get_desktop_icons_visible(),
        wallpaper_path: get_current_wallpaper_path(),
    }
}

pub fn restore_original_system_state(orig: &OriginalSystemSnapshot) {
    set_night_shift(false, 0);
    set_keep_awake(false);
    set_desktop_icons_visible(orig.desktop_icons_visible);
    set_os_dark_mode(orig.dark_mode);
    if orig.taskbar_visible {
        set_taskbar_mode(if orig.taskbar_auto_hide {
            "autohide"
        } else {
            "normal"
        });
    }
    // Restore clean work area to full monitor if needed
    let (mon, _) = get_primary_monitor_rects();
    unsafe {
        let mut rc = RECT {
            left: mon.left,
            top: mon.top,
            right: mon.right,
            bottom: mon.bottom - 40,
        };
        let _ = SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&mut rc as *mut RECT as *mut _),
            SPIF_SENDCHANGE,
        );
    }
}

pub fn get_cursor_pos() -> (i32, i32) {
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            (pt.x, pt.y)
        } else {
            (0, 0)
        }
    }
}

pub fn get_pixel_rgb(x: i32, y: i32) -> (u8, u8, u8) {
    unsafe {
        use windows::Win32::Graphics::Gdi::GetPixel;
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return (0, 0, 0);
        }
        let c = GetPixel(hdc, x, y).0;
        ReleaseDC(None, hdc);
        let r = (c & 0xFF) as u8;
        let g = ((c >> 8) & 0xFF) as u8;
        let b = ((c >> 16) & 0xFF) as u8;
        (r, g, b)
    }
}

pub fn sample_screen_grid_9x9(cx: i32, cy: i32) -> [(u8, u8, u8); 81] {
    let mut out = [(0u8, 0u8, 0u8); 81];
    unsafe {
        use windows::Win32::Graphics::Gdi::GetPixel;
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return out;
        }
        for dy in -4..=4 {
            for dx in -4..=4 {
                let c = GetPixel(hdc, cx + dx, cy + dy).0;
                let idx = ((dy + 4) * 9 + (dx + 4)) as usize;
                out[idx] = ((c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8);
            }
        }
        ReleaseDC(None, hdc);
    }
    out
}

pub fn copy_text_to_clipboard(text: &str) {
    unsafe {
        use windows::Win32::Foundation::HGLOBAL;
        use windows::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        let wide = to_wide(text);
        let bytes = wide.len() * 2;
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let ptr = GlobalLock(hmem);
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, bytes);
                let _ = GlobalUnlock(hmem);
                // CF_UNICODETEXT = 13
                let _ = SetClipboardData(13, Some(windows::Win32::Foundation::HANDLE(hmem.0)));
            }
        }
        let _ = CloseClipboard();
        let _ = HGLOBAL::default();
    }
}

pub fn get_window_text_by_hwnd(hwnd_id: isize) -> String {
    let hwnd = hwnd_from_isize(hwnd_id);
    get_window_title(hwnd)
}

pub fn read_wide_to_str(buf: &[u16]) -> String {
    from_wide_slice(buf)
}

/// Captures a window's current ScreenRect so Cockpit `真窗` docking can restore it cleanly later.
pub fn get_window_screen_rect(hwnd_id: isize) -> Option<ScreenRect> {
    unsafe {
        let hwnd = hwnd_from_isize(hwnd_id);
        if !IsWindow(Some(hwnd)).as_bool() {
            return None;
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_ok() {
            Some(ScreenRect {
                left: rc.left,
                top: rc.top,
                right: rc.right,
                bottom: rc.bottom,
            })
        } else {
            None
        }
    }
}

/// Docks a real native window directly above the Stage Wall Cockpit at `target` coordinates (`真窗` mode!).
pub fn dock_real_window_topmost(hwnd_id: isize, target: ScreenRect) {
    position_window_rect(hwnd_id, target);
    unsafe {
        let hwnd = hwnd_from_isize(hwnd_id);
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE,
            );
            focus_window(hwnd_id);
        }
    }
}

/// Releases a previously docked real window back to normal non-topmost z-order and original bounds.
pub fn undock_real_window(hwnd_id: isize, original_rect: Option<ScreenRect>) {
    unsafe {
        let hwnd = hwnd_from_isize(hwnd_id);
        if !IsWindow(Some(hwnd)).as_bool() {
            return;
        }
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    if let Some(rc) = original_rect {
        position_window_rect(hwnd_id, rc);
    }
}

/// Sends an inline quick-reply from a Stage Wall card directly into a target app window:
/// copies UTF-16 text to clipboard, focuses the target window, dispatches Ctrl+V + Enter via SendInput.
pub fn send_reply_to_window(hwnd_id: isize, text: &str, restore_hwnd: Option<isize>) {
    let trimmed = text.trim();
    if trimmed.is_empty() || hwnd_id == 0 {
        return;
    }
    copy_text_to_clipboard(trimmed);
    focus_window(hwnd_id);
    std::thread::sleep(std::time::Duration::from_millis(85));

    unsafe {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
            KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_RETURN,
        };
        let make = |vk: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        // Ctrl+V paste
        let paste = [
            make(VK_CONTROL.0, false),
            make(b'V' as u16, false),
            make(b'V' as u16, true),
            make(VK_CONTROL.0, true),
        ];
        let _ = SendInput(&paste, std::mem::size_of::<INPUT>() as i32);
        std::thread::sleep(std::time::Duration::from_millis(65));
        // Enter submit
        let enter = [make(VK_RETURN.0, false), make(VK_RETURN.0, true)];
        let _ = SendInput(&enter, std::mem::size_of::<INPUT>() as i32);
    }

    if let Some(back) = restore_hwnd {
        std::thread::sleep(std::time::Duration::from_millis(90));
        focus_window(back);
    }
}
