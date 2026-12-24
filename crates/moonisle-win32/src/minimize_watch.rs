use crate::icons::{self, IconBitmap};
use crate::util::{friendly_app_name, from_wide_slice, hwnd_from_isize, hwnd_to_isize};
use crossbeam_channel::{unbounded, Receiver, Sender};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClassNameW, GetSystemMetrics, GetWindowLongPtrW, GetWindowPlacement,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, MsgWaitForMultipleObjects, PeekMessageW, PostMessageW, TranslateMessage, GWL_EXSTYLE,
    GWL_STYLE, MSG, PM_REMOVE, QS_ALLINPUT, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWMAXIMIZED,
    WINDOWPLACEMENT, WINEVENT_OUTOFCONTEXT, WM_QUIT, WPF_RESTORETOMAXIMIZED, WS_CHILD,
    WS_EX_TOOLWINDOW,
};

const EVENT_SYSTEM_MINIMIZESTART: u32 = 0x0016;
const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
const DEDUP_WINDOW: Duration = Duration::from_millis(350);

#[derive(Clone)]
pub struct MinimizedWindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub app_name: String,
    pub exe_path: String,
    pub rect: (i32, i32, i32, i32),
    pub icon: Option<IconBitmap>,
}

pub enum MinimizeEvent {
    Minimized(MinimizedWindowInfo),
    Restored(isize),
}

static HOOK_STARTED: AtomicBool = AtomicBool::new(false);
static WAKE_HWND: AtomicIsize = AtomicIsize::new(0);
static WAKE_MSG: AtomicU32 = AtomicU32::new(0);
static EVENT_TX: OnceLock<Sender<MinimizeEvent>> = OnceLock::new();
static RECENT_MINIMIZED: OnceLock<Mutex<HashMap<isize, Instant>>> = OnceLock::new();

fn recent_map() -> &'static Mutex<HashMap<isize, Instant>> {
    RECENT_MINIMIZED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn wake_ui() {
    let raw = WAKE_HWND.load(Ordering::Relaxed);
    let msg = WAKE_MSG.load(Ordering::Relaxed);
    if raw != 0 && msg != 0 {
        unsafe {
            let _ = PostMessageW(Some(hwnd_from_isize(raw)), msg, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn is_window_minimized(hwnd_id: isize) -> bool {
    unsafe {
        let hwnd = hwnd_from_isize(hwnd_id);
        IsWindow(Some(hwnd)).as_bool() && IsIconic(hwnd).as_bool()
    }
}

/// Validates and clamps a source window rectangle into usable screen bounds.
pub fn normalize_capture_rect(
    rect: (i32, i32, i32, i32),
    fallback: (i32, i32, i32, i32),
    screen_w: i32,
    screen_h: i32,
) -> (i32, i32, i32, i32) {
    let pick = if rect.0 > -10_000 && rect.2 > rect.0 + 40 && rect.3 > rect.1 + 40 {
        rect
    } else if fallback.2 > fallback.0 + 40 && fallback.3 > fallback.1 + 40 {
        fallback
    } else {
        let w = (screen_w / 2).max(480);
        let h = (screen_h / 2).max(320);
        let x = (screen_w - w) / 2;
        let y = (screen_h - h) / 2;
        (x, y, x + w, y + h)
    };
    let sw = screen_w.max(320);
    let sh = screen_h.max(240);
    let l = pick.0.clamp(-sw, sw - 40);
    let t = pick.1.clamp(-sh, sh - 40);
    let r = pick.2.clamp(l + 40, sw * 2);
    let b = pick.3.clamp(t + 40, sh * 2);
    (l, t, r, b)
}

fn is_shell_class(cls: &str) -> bool {
    matches!(
        cls,
        "Shell_TrayWnd"
            | "Progman"
            | "WorkerW"
            | "TaskListThumbnailWnd"
            | "Windows.UI.Core.CoreWindow"
    )
}

fn query_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied <= 0 {
            String::new()
        } else {
            from_wide_slice(&buf[..copied as usize]).trim().to_string()
        }
    }
}

fn query_window_class(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut buf);
        if len <= 0 {
            String::new()
        } else {
            from_wide_slice(&buf[..len as usize])
        }
    }
}

fn query_exe_path(pid: u32) -> String {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .is_ok();
        let _ = CloseHandle(h);
        if ok && len > 0 {
            from_wide_slice(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

unsafe extern "system" fn minimize_winevent_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.0.is_null() || id_object != 0 || id_child != 0 {
        return;
    }
    let Some(tx) = EVENT_TX.get() else {
        return;
    };
    let hwnd_id = hwnd_to_isize(hwnd);
    if event == EVENT_SYSTEM_MINIMIZEEND {
        let _ = tx.send(MinimizeEvent::Restored(hwnd_id));
        wake_ui();
        return;
    }
    if event != EVENT_SYSTEM_MINIMIZESTART {
        return;
    }

    let mut pid = 0u32;
    let (style, ex_style) = unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (
            GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
            GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
        )
    };
    if pid == 0 || pid == std::process::id() {
        return;
    }
    if (style & WS_CHILD.0) != 0 || (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return;
    }
    let cls = query_window_class(hwnd);
    if is_shell_class(&cls) {
        return;
    }
    let title = query_window_title(hwnd);
    if title.is_empty() {
        return;
    }
    {
        let mut recent = recent_map().lock();
        let now = Instant::now();
        recent.retain(|_, at| now.duration_since(*at) < Duration::from_secs(5));
        if recent
            .get(&hwnd_id)
            .is_some_and(|at| now.duration_since(*at) < DEDUP_WINDOW)
        {
            return;
        }
        recent.insert(hwnd_id, now);
    }

    let (sw, sh, raw_rect, wp_ok, wp) = unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN).max(320);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(240);
        let mut raw_rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut raw_rect);
        let mut wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let wp_ok = GetWindowPlacement(hwnd, &mut wp).is_ok();
        (sw, sh, raw_rect, wp_ok, wp)
    };
    let fallback = if wp_ok {
        if wp.showCmd == SW_SHOWMAXIMIZED.0 as u32 || (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0 {
            (0, 0, sw, sh)
        } else {
            (
                wp.rcNormalPosition.left,
                wp.rcNormalPosition.top,
                wp.rcNormalPosition.right,
                wp.rcNormalPosition.bottom,
            )
        }
    } else {
        (0, 0, sw, sh)
    };
    let rect = normalize_capture_rect(
        (raw_rect.left, raw_rect.top, raw_rect.right, raw_rect.bottom),
        fallback,
        sw,
        sh,
    );
    let exe_path = query_exe_path(pid);
    let app_name = friendly_app_name(&exe_path, &title);
    let icon = icons::extract_window_icon_bgra(hwnd_id, 64)
        .or_else(|| (!exe_path.is_empty()).then(|| icons::extract_icon_bgra(&exe_path, 64)).flatten());

    let _ = tx.send(MinimizeEvent::Minimized(MinimizedWindowInfo {
        hwnd: hwnd_id,
        title,
        app_name,
        exe_path,
        rect,
        icon,
    }));
    wake_ui();
}

pub fn start_minimize_watcher(wake_hwnd: isize, wake_msg: u32) -> Receiver<MinimizeEvent> {
    WAKE_HWND.store(wake_hwnd, Ordering::Relaxed);
    WAKE_MSG.store(wake_msg, Ordering::Relaxed);
    let (tx, rx) = unbounded();
    let _ = EVENT_TX.set(tx);
    if !HOOK_STARTED.swap(true, Ordering::SeqCst) {
        let _ = std::thread::Builder::new()
            .name("moonisle-minimize-hook".into())
            .spawn(|| unsafe {
                let hook = SetWinEventHook(
                    EVENT_SYSTEM_MINIMIZESTART,
                    EVENT_SYSTEM_MINIMIZEEND,
                    None,
                    Some(minimize_winevent_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                );
                if hook.is_invalid() {
                    HOOK_STARTED.store(false, Ordering::SeqCst);
                    return;
                }
                let mut msg = MSG::default();
                loop {
                    let _ = MsgWaitForMultipleObjects(None, false, 500, QS_ALLINPUT);
                    let mut quit = false;
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        if msg.message == WM_QUIT {
                            quit = true;
                            break;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    if quit {
                        break;
                    }
                }
                let _ = UnhookWinEvent(hook);
            });
    }
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_capture_rect_uses_fallback_when_offscreen() {
        let r = normalize_capture_rect((-32000, -32000, -31840, -31972), (100, 80, 900, 680), 1920, 1080);
        assert_eq!(r, (100, 80, 900, 680));

        let r2 = normalize_capture_rect((-32000, -32000, -31840, -31972), (0, 0, 0, 0), 1920, 1080);
        assert!(r2.2 > r2.0 && r2.3 > r2.1);
    }
}
