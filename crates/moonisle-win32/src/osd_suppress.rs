use crate::app_index::mydockfinder_root_dir;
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
    GetMessageW, GetSystemMetrics, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsWindow, IsWindowVisible, SetWindowPos, ShowWindowAsync, TranslateMessage,
    EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, GA_ROOT, MSG, SM_CXSCREEN, SM_CYSCREEN,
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

fn get_window_title(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 128];
        let n = GetWindowTextW(hwnd, &mut buf);
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        }
    }
}

/// Identifies Windows 11 bottom-center hardware volume/brightness OSD flyout (`XamlExplorerHostIslandWindow`)
/// while strictly excluding Start Menu, Search, Task View, and Quick Settings panels.
fn is_win11_hardware_osd(hwnd: HWND, exp_pid: u32) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if exp_pid != 0 && pid != exp_pid {
            return false;
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return false;
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        // Win11 hardware indicator is a compact horizontal pill near bottom-center (typically ~200-360px x 48-110px at 100%-200% DPI).
        let sw = GetSystemMetrics(SM_CXSCREEN).max(1);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(1);
        if w < 120 || w > (sw / 3).max(460) || h < 30 || h > 190 {
            return false;
        }
        let cx = (rc.left + rc.right) / 2;
        let center_diff = (cx - sw / 2).abs();
        if center_diff > (sw / 10).max(140) {
            return false;
        }
        if rc.top < (sh * 62) / 100 || rc.bottom > sh + 20 {
            return false;
        }
        let title = get_window_title(hwnd).to_ascii_lowercase();
        if title.contains("start")
            || title.contains("search")
            || title.contains("task")
            || title.contains("notification")
            || title.contains("quick")
        {
            return false;
        }
        true
    }
}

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
        // Windows 11 hardware volume/brightness flyout scan
        let xaml_cls = to_wide("XamlExplorerHostIslandWindow");
        let mut after_x = HWND::default();
        for _ in 0..64 {
            match FindWindowExW(None, Some(after_x), PCWSTR(xaml_cls.as_ptr()), PCWSTR::null()) {
                Ok(h) if !h.0.is_null() => {
                    if is_win11_hardware_osd(h, exp_pid) {
                        suppress_osd_hwnd(h);
                    }
                    after_x = h;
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
    } else if cls == "XamlExplorerHostIslandWindow" {
        if is_win11_hardware_osd(hwnd, exp_pid) {
            suppress_osd_hwnd(hwnd);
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
/// the Windows 10/11 native Volume/Brightness/Media OSD box.
pub fn suppress_win10_native_osd(hide: bool) {
    HIDE_OSD.store(hide, Ordering::Relaxed);
    if hide {
        ensure_osd_hook_thread();
        scan_and_clip_all_native_osd();
    } else {
        restore_all_native_osd();
    }
}

/// Byte-preserving INI updater for MyDockFinder's `[finder] mediatype=...` setting.
/// Supports both UTF-16LE with BOM (used by current MyDockFinder builds) and ASCII/UTF-8.
/// `mediatype=0` switches MyDockFinder back to System style (disables its custom volume/brightness HUD).
/// Returns `(updated_bytes, previous_value_if_found, changed)`.
pub fn patch_mydockfinder_mediatype_bytes(raw: &[u8], new_val: &str) -> (Vec<u8>, Option<String>, bool) {
    if let Some(body) = raw.strip_prefix(&[0xFF, 0xFE]) {
        let mut units = Vec::with_capacity(body.len() / 2);
        for chunk in body.chunks_exact(2) {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        let text = String::from_utf16_lossy(&units);
        let (updated_text, prev, changed) = patch_mydockfinder_mediatype_str(&text, new_val);
        if !changed {
            return (raw.to_vec(), prev, false);
        }
        let mut out = Vec::with_capacity(2 + updated_text.len() * 2);
        out.extend_from_slice(&[0xFF, 0xFE]);
        for u in updated_text.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        return (out, prev, true);
    }

    let mut out = Vec::with_capacity(raw.len() + 32);
    let mut in_finder = false;
    let mut replaced = false;
    let mut prev_val: Option<String> = None;

    for chunk in raw.split_inclusive(|&b| b == b'\n') {
        let (line_no_nl, nl) = if let Some(s) = chunk.strip_suffix(b"\r\n") {
            (s, &b"\r\n"[..])
        } else if let Some(s) = chunk.strip_suffix(b"\n") {
            (s, &b"\n"[..])
        } else {
            (chunk, &b""[..])
        };
        let trimmed = trim_ascii_bytes(line_no_nl);
        if trimmed.starts_with(b"[") && trimmed.ends_with(b"]") {
            let sec = &trimmed[1..trimmed.len() - 1];
            let entering_finder = sec.eq_ignore_ascii_case(b"finder");
            if in_finder && !entering_finder && !replaced {
                out.extend_from_slice(b"mediatype=");
                out.extend_from_slice(new_val.as_bytes());
                out.extend_from_slice(if nl.is_empty() { b"\r\n" } else { nl });
                replaced = true;
            }
            in_finder = entering_finder;
            out.extend_from_slice(chunk);
            continue;
        }
        if in_finder {
            if let Some(eq) = trimmed.iter().position(|&b| b == b'=') {
                let key = trim_ascii_bytes(&trimmed[..eq]);
                if key.eq_ignore_ascii_case(b"mediatype") {
                    let val = trim_ascii_bytes(&trimmed[eq + 1..]);
                    prev_val = Some(String::from_utf8_lossy(val).into_owned());
                    if val == new_val.as_bytes() {
                        out.extend_from_slice(chunk);
                        replaced = true;
                        continue;
                    }
                    out.extend_from_slice(b"mediatype=");
                    out.extend_from_slice(new_val.as_bytes());
                    out.extend_from_slice(nl);
                    replaced = true;
                    continue;
                }
            }
        }
        out.extend_from_slice(chunk);
    }

    if !replaced {
        if !out.is_empty() && !out.ends_with(b"\n") {
            out.extend_from_slice(b"\r\n");
        }
        if !in_finder {
            out.extend_from_slice(b"[finder]\r\n");
        }
        out.extend_from_slice(b"mediatype=");
        out.extend_from_slice(new_val.as_bytes());
        out.extend_from_slice(b"\r\n");
    }

    let changed = out != raw;
    (out, prev_val, changed)
}

fn patch_mydockfinder_mediatype_str(raw: &str, new_val: &str) -> (String, Option<String>, bool) {
    let mut out = String::with_capacity(raw.len() + 32);
    let mut in_finder = false;
    let mut replaced = false;
    let mut prev_val: Option<String> = None;

    for chunk in raw.split_inclusive('\n') {
        let (line_no_nl, nl) = if let Some(s) = chunk.strip_suffix("\r\n") {
            (s, "\r\n")
        } else if let Some(s) = chunk.strip_suffix('\n') {
            (s, "\n")
        } else {
            (chunk, "")
        };
        let trimmed = line_no_nl.trim();
        if let Some(sec) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let entering_finder = sec.eq_ignore_ascii_case("finder");
            if in_finder && !entering_finder && !replaced {
                out.push_str("mediatype=");
                out.push_str(new_val);
                out.push_str(if nl.is_empty() { "\r\n" } else { nl });
                replaced = true;
            }
            in_finder = entering_finder;
            out.push_str(chunk);
            continue;
        }
        if in_finder {
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim().eq_ignore_ascii_case("mediatype") {
                    let v = v.trim();
                    prev_val = Some(v.to_string());
                    if v == new_val {
                        out.push_str(chunk);
                        replaced = true;
                        continue;
                    }
                    out.push_str("mediatype=");
                    out.push_str(new_val);
                    out.push_str(nl);
                    replaced = true;
                    continue;
                }
            }
        }
        out.push_str(chunk);
    }

    if !replaced {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str("\r\n");
        }
        if !in_finder {
            out.push_str("[finder]\r\n");
        }
        out.push_str("mediatype=");
        out.push_str(new_val);
        out.push_str("\r\n");
    }

    let changed = out != raw;
    (out, prev_val, changed)
}

fn trim_ascii_bytes(mut s: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = s.split_first() {
        if first.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = s.split_last() {
        if last.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Applies or restores MyDockFinder's volume/brightness OSD setting in `config.ini`.
/// When `disable == true`, sets `[finder] mediatype=0` (disabling MyDockFinder's own HUD so MoonIsle handles it)
/// and returns the previous non-zero `mediatype` value if one existed.
pub fn set_mydockfinder_osd_disabled(disable: bool, saved_prev: Option<&str>) -> Option<String> {
    let root = mydockfinder_root_dir()?;
    let ini_path = root.join("config.ini");
    let raw = std::fs::read(&ini_path).ok()?;
    let target = if disable {
        "0"
    } else {
        saved_prev
            .filter(|v| !v.trim().is_empty() && v.trim() != "0")
            .unwrap_or("2")
    };
    let (updated, prev, changed) = patch_mydockfinder_mediatype_bytes(&raw, target);
    if changed {
        let _ = std::fs::write(&ini_path, updated);
    }
    if disable {
        prev.filter(|v| v != "0").or_else(|| saved_prev.map(str::to_owned))
    } else {
        saved_prev.map(str::to_owned)
    }
}

/// Reads current `[finder] mediatype` from MyDockFinder's `config.ini` if installed.
pub fn query_mydockfinder_mediatype() -> Option<String> {
    let root = mydockfinder_root_dir()?;
    let raw = std::fs::read(root.join("config.ini")).ok()?;
    let text = if let Some(body) = raw.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = body
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&raw).into_owned()
    };
    let mut in_finder = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(sec) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_finder = sec.eq_ignore_ascii_case("finder");
            continue;
        }
        if in_finder {
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim().eq_ignore_ascii_case("mediatype") {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    None
}

/// Restarts MyDockFinder cleanly so updated `config.ini` (`mediatype`) takes effect immediately.
pub fn restart_mydockfinder() -> bool {
    let Some(root) = mydockfinder_root_dir() else {
        return false;
    };
    let exe = ["Dock_64.exe", "MyDock.exe", "Dock.exe"]
        .into_iter()
        .map(|n| root.join(n))
        .find(|p| p.exists());
    let Some(exe) = exe else {
        return false;
    };
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    for proc_name in ["Dock_64.exe", "MyDock.exe", "Dock.exe"] {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/IM", proc_name])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    std::thread::sleep(std::time::Duration::from_millis(280));
    std::process::Command::new(&exe)
        .current_dir(&root)
        .spawn()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::patch_mydockfinder_mediatype_bytes;

    #[test]
    fn patches_finder_mediatype_without_corrupting_other_bytes() {
        let sample = b"[normal]\r\nfoo=\xB1\xB1\xBE\xA9\r\n[finder]\r\naudio=10\r\nmediatype=2\r\n[end]\r\nx=1\r\n";
        let (out, prev, changed) = patch_mydockfinder_mediatype_bytes(sample, "0");
        assert!(changed);
        assert_eq!(prev.as_deref(), Some("2"));
        assert!(out.starts_with(b"[normal]\r\nfoo=\xB1\xB1\xBE\xA9\r\n[finder]\r\naudio=10\r\nmediatype=0\r\n[end]\r\n"));
    }

    #[test]
    fn patches_utf16le_bom_finder_mediatype() {
        let text = "[normal]\r\napp=哔哩哔哩\r\n[finder]\r\naudio=10\r\nmediatype=2\r\n[end]\r\n";
        let mut raw = vec![0xFF, 0xFE];
        for u in text.encode_utf16() {
            raw.extend_from_slice(&u.to_le_bytes());
        }
        let (out, prev, changed) = patch_mydockfinder_mediatype_bytes(&raw, "0");
        assert!(changed);
        assert_eq!(prev.as_deref(), Some("2"));
        assert!(out.starts_with(&[0xFF, 0xFE]));
        let decoded: Vec<u16> = out[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let s = String::from_utf16(&decoded).unwrap();
        assert!(s.contains("app=哔哩哔哩"));
        assert!(s.contains("mediatype=0\r\n"));
        assert!(!s.contains("mediatype=2"));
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
