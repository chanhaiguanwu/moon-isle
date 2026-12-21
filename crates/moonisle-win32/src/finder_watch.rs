use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows_core::BOOL;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumWindows, GetMessageW, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, TranslateMessage, MSG, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, WINEVENT_OUTOFCONTEXT,
};

const RESCAN_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, Default)]
pub struct FinderBar {
    pub rect: RECT,
    pub visible: bool,
}

struct WatchState {
    bar: FinderBar,
    changed: bool,
    last_scan: Instant,
}

static STATE: OnceLock<Mutex<WatchState>> = OnceLock::new();
static DIRTY: AtomicBool = AtomicBool::new(true);
static HOOK_STARTED: AtomicBool = AtomicBool::new(false);

fn state() -> &'static Mutex<WatchState> {
    STATE.get_or_init(|| {
        Mutex::new(WatchState {
            bar: FinderBar::default(),
            changed: true,
            last_scan: Instant::now() - RESCAN_INTERVAL,
        })
    })
}

fn process_is_finder(hwnd: HWND) -> bool {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.is_ok()
            && String::from_utf16_lossy(&path[..len as usize])
                .to_ascii_lowercase()
                .contains("mydockfinder")
    }
}

struct EnumContext {
    best: Option<(i32, FinderBar)>,
}

unsafe extern "system" fn enum_window(hwnd: HWND, data: LPARAM) -> BOOL {
    unsafe {
        let ctx = &mut *(data.0 as *mut EnumContext);
        if !process_is_finder(hwnd) {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return BOOL(1);
        }
        let height = rect.bottom - rect.top;
        if height <= 0 || height >= 80 || rect.top >= 40 {
            return BOOL(1);
        }
        let width = rect.right - rect.left;
        if width <= 0 {
            return BOOL(1);
        }
        let candidate = FinderBar {
            rect,
            visible: IsWindowVisible(hwnd).as_bool(),
        };
        if ctx.best.as_ref().map_or(true, |(best_width, _)| width > *best_width) {
            ctx.best = Some((width, candidate));
        }
        BOOL(1)
    }
}

fn enumerate_finder_bar() -> FinderBar {
    let mut ctx = EnumContext { best: None };
    unsafe {
        let _ = EnumWindows(Some(enum_window), LPARAM(&mut ctx as *mut EnumContext as isize));
    }
    ctx.best.map(|(_, bar)| bar).unwrap_or_default()
}

fn same_bar(a: FinderBar, b: FinderBar) -> bool {
    a.visible == b.visible
        && a.rect.left == b.rect.left
        && a.rect.top == b.rect.top
        && a.rect.right == b.rect.right
        && a.rect.bottom == b.rect.bottom
}

unsafe extern "system" fn finder_winevent_proc(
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
    if matches!(
        event,
        EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_DESTROY
    ) {
        DIRTY.store(true, Ordering::Release);
    }
}

fn ensure_hook_thread() {
    if HOOK_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawn = std::thread::Builder::new()
        .name("moonisle-finder-hook".into())
        .spawn(|| unsafe {
            let hook = SetWinEventHook(
                EVENT_OBJECT_DESTROY,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(finder_winevent_proc),
                0,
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
        });
    if spawn.is_err() {
        HOOK_STARTED.store(false, Ordering::SeqCst);
    }
}

fn refresh_if_needed() {
    ensure_hook_thread();
    let should_scan = {
        let st = state().lock();
        DIRTY.load(Ordering::Acquire) || st.last_scan.elapsed() >= RESCAN_INTERVAL
    };
    if !should_scan {
        return;
    }
    DIRTY.store(false, Ordering::Release);
    let next = enumerate_finder_bar();
    let mut st = state().lock();
    st.last_scan = Instant::now();
    if !same_bar(st.bar, next) {
        st.bar = next;
        st.changed = true;
    }
}

/// Returns the latest MyDockFinder top bar snapshot, silently empty if it cannot be queried.
pub fn finder_bar_snapshot() -> FinderBar {
    refresh_if_needed();
    state().lock().bar
}

/// Returns true once after the snapshot changes due to a window event or fallback rescan.
pub fn take_finder_bar_changed() -> bool {
    refresh_if_needed();
    let mut st = state().lock();
    std::mem::take(&mut st.changed)
}
