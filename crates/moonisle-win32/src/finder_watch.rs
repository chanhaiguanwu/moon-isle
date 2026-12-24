use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
    MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, EVENT_OBJECT_DESTROY,
    EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, MSG, PM_REMOVE,
    QS_ALLINPUT, WINEVENT_OUTOFCONTEXT, WM_QUIT,
};

const RESCAN_INTERVAL: Duration = Duration::from_secs(5);
const EVENT_DEBOUNCE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, Default)]
pub struct FinderBar {
    pub rect: RECT,
    pub visible: bool,
}

struct WatchState {
    bar: FinderBar,
    install_dir: Option<PathBuf>,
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
            install_dir: None,
            changed: true,
            last_scan: Instant::now() - RESCAN_INTERVAL,
        })
    })
}

fn finder_dir_of(hwnd: HWND) -> Option<PathBuf> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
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
        if result.is_err() {
            return None;
        }
        let exe = String::from_utf16_lossy(&path[..len as usize]);
        let exe_path = PathBuf::from(&exe);
        let exe_lower = exe.to_ascii_lowercase();
        let parent = exe_path.parent().map(|p| p.to_path_buf());
        if exe_lower.contains("mydockfinder") {
            return parent;
        }
        if let Some(ref dir) = parent {
            let fname = exe_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(fname.as_str(), "dock_64.exe" | "mydock.exe")
                && (dir.join("config.ini").exists()
                    || dir.join("padconfig.xml").exists()
                    || dir.join("launchpad").is_dir())
            {
                return parent;
            }
        }
        None
    }
}

struct EnumContext {
    best: Option<(i32, FinderBar)>,
    install_dir: Option<PathBuf>,
}

unsafe extern "system" fn enum_window(hwnd: HWND, data: LPARAM) -> BOOL {
    unsafe {
        let ctx = &mut *(data.0 as *mut EnumContext);
        let Some(dir) = finder_dir_of(hwnd) else {
            return BOOL(1);
        };
        if ctx.install_dir.is_none() {
            ctx.install_dir = Some(dir);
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

fn enumerate_finder_bar() -> (FinderBar, Option<PathBuf>) {
    let mut ctx = EnumContext { best: None, install_dir: None };
    unsafe {
        let _ = EnumWindows(Some(enum_window), LPARAM(&mut ctx as *mut EnumContext as isize));
    }
    (ctx.best.map(|(_, bar)| bar).unwrap_or_default(), ctx.install_dir)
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

fn run_scan_and_update() {
    let (next, dir) = enumerate_finder_bar();
    let mut st = state().lock();
    st.last_scan = Instant::now();
    if dir.is_some() {
        st.install_dir = dir;
    }
    if !same_bar(st.bar, next) {
        st.bar = next;
        st.changed = true;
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
            // Initial scan off the UI thread so the main render loop never blocks on EnumWindows.
            DIRTY.store(false, Ordering::Release);
            run_scan_and_update();

            let mut msg = MSG::default();
            loop {
                let _ = MsgWaitForMultipleObjects(None, false, 250, QS_ALLINPUT);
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
                let elapsed = state().lock().last_scan.elapsed();
                let should_scan = (DIRTY.load(Ordering::Acquire) && elapsed >= EVENT_DEBOUNCE)
                    || elapsed >= RESCAN_INTERVAL;
                if should_scan {
                    DIRTY.store(false, Ordering::Release);
                    run_scan_and_update();
                }
            }
            let _ = UnhookWinEvent(hook);
            HOOK_STARTED.store(false, Ordering::SeqCst);
        });
    if spawn.is_err() {
        HOOK_STARTED.store(false, Ordering::SeqCst);
    }
}

/// Returns the latest MyDockFinder top bar snapshot without blocking the UI thread.
pub fn finder_bar_snapshot() -> FinderBar {
    ensure_hook_thread();
    state().lock().bar
}

/// Returns the detected MyDockFinder installation directory, if running.
pub fn finder_install_dir() -> Option<PathBuf> {
    ensure_hook_thread();
    state().lock().install_dir.clone()
}

/// Returns true once after the snapshot changes due to a window event or fallback rescan.
pub fn take_finder_bar_changed() -> bool {
    ensure_hook_thread();
    let mut st = state().lock();
    std::mem::take(&mut st.changed)
}
