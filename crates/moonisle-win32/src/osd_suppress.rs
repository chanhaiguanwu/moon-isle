use crate::util::{hwnd_from_isize, hwnd_to_isize, to_wide};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn, HRGN};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumChildWindows, FindWindowExW, FindWindowW, GetAncestor, GetClassNameW,
    GetMessageW, GetWindowRect, GetWindowThreadProcessId, IsWindow, IsWindowVisible, SetWindowPos,
    ShowWindowAsync, TranslateMessage, EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, GA_ROOT, MSG,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, WINEVENT_OUTOFCONTEXT,
};

struct OsdState {
    clipped_hwnds: HashSet<isize>,
    orig_pos: HashMap<isize, (i32, i32)>,
}

static OSD_STATE: OnceLock<Mutex<OsdState>> = OnceLock::new();
static HIDE_OSD: AtomicBool = AtomicBool::new(false);
static HOOK_STARTED: AtomicBool = AtomicBool::new(false);
static EXPLORER_PID: AtomicU32 = AtomicU32::new(0);

fn osd_state() -> &'static Mutex<OsdState> {
    OSD_STATE.get_or_init(|| {
        Mutex::new(OsdState {
            clipped_hwnds: HashSet::new(),
            orig_pos: HashMap::new(),
        })
    })
}

fn find_explorer_pid() -> u32 {
    unsafe {
        let cls = to_wide("Shell_TrayWnd");
        if let Ok(tray) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
            if !tray.0.is_null() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(tray, Some(&mut pid));
                return pid;
            }
        }
    }
    0
}

fn get_class_name(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut buf);
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        }
    }
}

fn has_directui_child(root: HWND) -> bool {
    unsafe {
        let ui_cls = to_wide("DirectUIHWND");
        if let Ok(direct) = FindWindowExW(Some(root), None, PCWSTR(ui_cls.as_ptr()), PCWSTR::null())
        {
            if !direct.0.is_null() {
                return true;
            }
        }
        // Check nested children too (handles Win10 19045 rebuilt OSD hosts)
        struct Ctx {
            found: bool,
        }
        unsafe extern "system" fn cb(child: HWND, lparam: LPARAM) -> BOOL {
            unsafe {
                let ctx = &mut *(lparam.0 as *mut Ctx);
                if get_class_name(child) == "DirectUIHWND" {
                    ctx.found = true;
                    return BOOL(0);
                }
                BOOL(1)
            }
        }
        let mut ctx = Ctx { found: false };
        let _ = EnumChildWindows(Some(root), Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
        ctx.found
    }
}

fn is_native_osd_host(hwnd: HWND, exp_pid: u32) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if exp_pid != 0 && pid != exp_pid {
            return false;
        }
    }
    has_directui_child(hwnd)
}

fn suppress_osd_hwnd(hwnd: HWND) {
    let hid = hwnd_to_isize(hwnd);
    unsafe {
        let mut rc = RECT::default();
        let mut on_screen = false;
        if GetWindowRect(hwnd, &mut rc).is_ok() && rc.left > -16000 && rc.top > -16000 {
            on_screen = true;
            let mut st = osd_state().lock();
            st.orig_pos.entry(hid).or_insert((rc.left, rc.top));
        }

        let first_clip = {
            let mut st = osd_state().lock();
            if st.clipped_hwnds.len() > 32 {
                st.clipped_hwnds.clear();
            }
            st.clipped_hwnds.insert(hid)
        };

        // Clip 100% of pixels to an empty 0x0 region AND park off-screen synchronously
        // so Frame 1 of Windows 10's black Volume/Media box NEVER flashes!
        if first_clip || on_screen {
            let empty_rgn = CreateRectRgn(0, 0, 0, 0);
            if !empty_rgn.is_invalid() {
                if SetWindowRgn(hwnd, Some(empty_rgn), true) == 0 {
                    let _ = DeleteObject(empty_rgn.into());
                }
            }
            let _ = SetWindowPos(
                hwnd,
                None,
                -32000,
                -32000,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        if IsWindowVisible(hwnd).as_bool() {
            // Single async SW_HIDE only (NEVER SW_MINIMIZE, which causes Explorer 50% CPU spin!)
            let _ = ShowWindowAsync(hwnd, SW_HIDE);
        }
    }
}

fn scan_and_clip_all_native_osd() {
    let exp_pid = find_explorer_pid();
    if exp_pid != 0 {
        EXPLORER_PID.store(exp_pid, Ordering::Relaxed);
    }
    unsafe {
        let host_cls = to_wide("NativeHWNDHost");
        let mut after = HWND::default();
        for _ in 0..64 {
            match FindWindowExW(None, Some(after), PCWSTR(host_cls.as_ptr()), PCWSTR::null()) {
                Ok(h) if !h.0.is_null() => {
                    // Proactively clip even currently-hidden NativeHWNDHost windows so Frame 1 never appears!
                    if is_native_osd_host(h, exp_pid) {
                        suppress_osd_hwnd(h);
                    }
                    after = h;
                }
                _ => break,
            }
        }
    }
}

fn restore_all_native_osd() {
    let (clipped, saved) = {
        let mut st = osd_state().lock();
        let c: Vec<isize> = st.clipped_hwnds.drain().collect();
        let s: HashMap<isize, (i32, i32)> = st.orig_pos.drain().collect();
        (c, s)
    };
    unsafe {
        for hid in clipped {
            let h = hwnd_from_isize(hid);
            if !IsWindow(Some(h)).as_bool() {
                continue;
            }
            let _ = SetWindowRgn(h, Some(HRGN::default()), true);
            if let Some(&(ox, oy)) = saved.get(&hid) {
                let _ = SetWindowPos(
                    h,
                    None,
                    ox,
                    oy,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                );
            }
        }
    }
}

unsafe extern "system" fn osd_winevent_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if !HIDE_OSD.load(Ordering::Relaxed) || id_object != 0 || id_child != 0 || hwnd.0.is_null() {
        return;
    }
    if event != EVENT_OBJECT_SHOW && event != EVENT_OBJECT_CREATE {
        return;
    }
    let exp_pid = EXPLORER_PID.load(Ordering::Relaxed);
    let cls = get_class_name(hwnd);
    if cls == "NativeHWNDHost" {
        if is_native_osd_host(hwnd, exp_pid) {
            suppress_osd_hwnd(hwnd);
        }
    } else if cls == "DirectUIHWND" {
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        if !root.0.is_null() && root != hwnd && get_class_name(root) == "NativeHWNDHost" {
            if is_native_osd_host(root, exp_pid) {
                suppress_osd_hwnd(root);
            }
        }
    }
}

fn ensure_osd_hook_thread() {
    if HOOK_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let exp_pid = find_explorer_pid();
    EXPLORER_PID.store(exp_pid, Ordering::Relaxed);
    std::thread::Builder::new()
        .name("macdesk-osd-hook".into())
        .spawn(move || unsafe {
            let hook = SetWinEventHook(
                EVENT_OBJECT_CREATE,
                EVENT_OBJECT_SHOW,
                None,
                Some(osd_winevent_proc),
                exp_pid,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            if hook.is_invalid() {
                HOOK_STARTED.store(false, Ordering::SeqCst);
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWinEvent(hook);
            HOOK_STARTED.store(false, Ordering::SeqCst);
        })
        .ok();
}

/// Suppresses (0x0 region clip + offscreen park + Explorer SetWinEventHook) or cleanly restores
/// the Windows 10 native black Volume/Media OSD box (`NativeHWNDHost` -> `DirectUIHWND`).
pub fn suppress_win10_native_osd(hide: bool) {
    HIDE_OSD.store(hide, Ordering::Relaxed);
    if hide {
        ensure_osd_hook_thread();
        scan_and_clip_all_native_osd();
    } else {
        restore_all_native_osd();
    }
}

/// Spawns `macdesk-guard.exe` attached to current PID with a named clean-exit event.
/// If MacDesk crashes or is force-killed before signaling clean exit, the tiny guard restores Taskbar & Gamma immediately.
pub struct CrashGuardHandle {
    clean_event: Option<windows::Win32::Foundation::HANDLE>,
}

impl CrashGuardHandle {
    pub fn spawn(restore_autohide: bool) -> Self {
        let pid = std::process::id();
        let event_name = format!("Local\\MacDeskRS_CleanExit_{pid}");
        let clean_event = unsafe {
            use windows::Win32::System::Threading::CreateEventW;
            let w = to_wide(&event_name);
            CreateEventW(None, true, false, PCWSTR(w.as_ptr())).ok()
        };

        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let guard_exe = dir.join("macdesk-guard.exe");
                if guard_exe.exists() {
                    let _ = std::process::Command::new(guard_exe)
                        .args([
                            "--pid",
                            &pid.to_string(),
                            "--event",
                            &event_name,
                            "--restore-autohide",
                            if restore_autohide { "1" } else { "0" },
                            "--restore-gamma",
                        ])
                        .spawn();
                }
            }
        }

        Self { clean_event }
    }

    pub fn signal_clean_exit(&mut self) {
        if let Some(ev) = self.clean_event.take() {
            unsafe {
                use windows::Win32::Foundation::CloseHandle;
                use windows::Win32::System::Threading::SetEvent;
                let _ = SetEvent(ev);
                let _ = CloseHandle(ev);
            }
        }
    }
}

impl Drop for CrashGuardHandle {
    fn drop(&mut self) {
        self.signal_clean_exit();
    }
}
