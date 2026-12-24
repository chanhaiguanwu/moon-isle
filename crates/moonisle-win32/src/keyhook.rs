use crossbeam_channel::{unbounded, Sender};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CAPITAL, VK_CONTROL, VK_DOWN, VK_F1, VK_LEFT, VK_LWIN,
    VK_MENU, VK_NUMLOCK, VK_OEM_3, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_UP,
    VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetGUIThreadInfo, GetMessageW,
    GetWindowThreadProcessId, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    GUITHREADINFO, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN,
    WM_SYSKEYUP,
};

const LLKHF_INJECTED: u32 = 0x10;
const VK_MASK: u16 = 0xE8; // Reserved unassigned VK used to cleanly mask Start Menu on pure Win tap

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    ToggleLaunchpad,
    ToggleSwitcher,
    ToggleStageWall,
    StartColorPicker,
    ToggleTaskbar,
    SnapLeft,
    SnapRight,
    SnapTop,
    SnapBottom,
    SnapCenter,
    SnapMaximize,
    PinActiveTop,
    VolumeUp,
    VolumeDown,
    VolumeMute,
    WinTap,
    WinA,
}

enum MaskCmd {
    MaskOnly,
    MaskAndWinUp(u16),
}

struct HookState {
    win_down: bool,
    other_key: bool,
    win_down_at: Option<Instant>,
    swallowed_key: u16,
}

static HOOK_TX: OnceLock<Mutex<Option<Sender<HotkeyEvent>>>> = OnceLock::new();
static MASK_TX: OnceLock<Mutex<Option<Sender<MaskCmd>>>> = OnceLock::new();
static STATE: OnceLock<Mutex<HookState>> = OnceLock::new();
static SWITCH_KEYS: OnceLock<Mutex<SwitchKeys>> = OnceLock::new();
static INPUT_GEN: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub struct SwitchKeys {
    held: u8,
    used: bool,
    context: (usize, usize),
    pending: Option<((usize, usize), Instant)>,
}

impl SwitchKeys {
    pub fn key(&mut self, vk: u32, down: bool, context: (usize, usize), now: Instant) {
        let bit = match vk {
            0x10 | 0xA0 | 0xA1 => 1,
            0x11 | 0xA2 | 0xA3 => 2,
            0x12 | 0xA4 | 0xA5 => 4,
            0x5B | 0x5C => 8,
            _ => 0,
        };
        if bit == 0 {
            if down {
                self.pending = if vk == 0x20 && self.held == 8 {
                    Some((context, now))
                } else {
                    None
                };
                self.used = true;
            }
            return;
        }
        if down && self.held == 0 {
            self.used = false;
            self.context = context;
        }
        if self.context != context {
            self.used = true;
            self.pending = None;
        }
        let before = self.held;
        if down {
            self.held |= bit;
        } else {
            self.held &= !bit;
        }
        let chord = if down { self.held } else { before };
        if !self.used && (chord & 1) != 0 && (chord & 8) == 0 {
            self.pending = Some((context, now));
        }
    }

    pub fn allows(&mut self, context: (usize, usize), now: Instant) -> bool {
        if self.pending.is_some_and(|(target, at)| {
            target != context || now.saturating_duration_since(at) > std::time::Duration::from_millis(500)
        }) {
            self.pending = None;
        }
        self.pending.is_some()
    }

    pub fn clear(&mut self) {
        self.pending = None;
        self.used = true;
    }
}

pub fn input_event_gen() -> u64 {
    INPUT_GEN.load(Ordering::Relaxed)
}

pub fn allows_ime_switch(context: (usize, usize)) -> bool {
    let lock = SWITCH_KEYS.get_or_init(|| Mutex::new(SwitchKeys::default()));
    lock.lock().allows(context, Instant::now())
}

pub fn consume_ime_switch() {
    if let Some(lock) = SWITCH_KEYS.get() {
        lock.lock().clear();
    }
}

static INTERCEPT_VOL: AtomicBool = AtomicBool::new(true);
static INTERCEPT_WIN_TAP: AtomicBool = AtomicBool::new(false);
static INTERCEPT_WIN_A: AtomicBool = AtomicBool::new(false);
static HOOK_STARTED: AtomicBool = AtomicBool::new(false);

fn key_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

fn send_key_inputs(items: &[(u16, bool)]) {
    let inputs: Vec<INPUT> = items
        .iter()
        .map(|&(vk, up)| INPUT {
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
        })
        .collect();
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn emit(ev: HotkeyEvent) {
    if let Some(lock) = HOOK_TX.get() {
        if let Some(tx) = lock.lock().as_ref() {
            let _ = tx.try_send(ev);
        }
    }
}

fn enqueue_mask(cmd: MaskCmd) {
    if let Some(lock) = MASK_TX.get() {
        if let Some(tx) = lock.lock().as_ref() {
            let _ = tx.try_send(cmd);
        }
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            // Never re-intercept synthetic SendInput / keybd_event injections!
            if (kb.flags.0 & LLKHF_INJECTED) != 0 {
                return CallNextHookEx(None, code, wparam, lparam);
            }

            let vk = kb.vkCode as u16;
            let msg = wparam.0 as u32;
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

            // Observe CapsLock / NumLock / IME switch keys passively (never swallow!).
            {
                let fg = GetForegroundWindow();
                let tid = GetWindowThreadProcessId(fg, None);
                let mut gui = GUITHREADINFO {
                    cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                    ..Default::default()
                };
                let focus = if GetGUIThreadInfo(tid, &mut gui).is_ok() && !gui.hwndFocus.0.is_null() {
                    gui.hwndFocus
                } else {
                    fg
                };
                let sk = SWITCH_KEYS.get_or_init(|| Mutex::new(SwitchKeys::default()));
                let mut guard = sk.lock();
                guard.key(kb.vkCode, is_down, (fg.0 as usize, focus.0 as usize), Instant::now());
                let wake = vk == VK_CAPITAL.0 || vk == VK_NUMLOCK.0 || guard.pending.is_some();
                drop(guard);
                if wake {
                    INPUT_GEN.fetch_add(1, Ordering::Relaxed);
                }
            }
            let alt = key_down(VK_MENU.0 as i32);
            let ctrl = key_down(VK_CONTROL.0 as i32);
            let shift = key_down(VK_SHIFT.0 as i32);

            // 1. Hardware Volume Keys (swallow both Down & Up cleanly when enabled)
            if INTERCEPT_VOL.load(Ordering::Relaxed)
                && (vk == VK_VOLUME_UP.0 || vk == VK_VOLUME_DOWN.0 || vk == VK_VOLUME_MUTE.0)
                && !ctrl
                && !alt
                && !key_down(VK_LWIN.0 as i32)
                && !key_down(VK_RWIN.0 as i32)
            {
                if is_down {
                    if vk == VK_VOLUME_UP.0 {
                        emit(HotkeyEvent::VolumeUp);
                    } else if vk == VK_VOLUME_DOWN.0 {
                        emit(HotkeyEvent::VolumeDown);
                    } else {
                        emit(HotkeyEvent::VolumeMute);
                    }
                }
                if is_down || is_up {
                    return LRESULT(1);
                }
            }

            // 2. Win Key Pure-Tap vs Win+Combo State Machine (zero broken Win+D / Win+E / Win+Shift+S!)
            let st_lock = STATE.get_or_init(|| {
                Mutex::new(HookState {
                    win_down: false,
                    other_key: false,
                    win_down_at: None,
                    swallowed_key: 0,
                })
            });

            if vk == VK_LWIN.0 || vk == VK_RWIN.0 {
                let mut st = st_lock.lock();
                if is_down {
                    if !st.win_down {
                        st.win_down = true;
                        st.other_key = false;
                        st.win_down_at = Some(Instant::now());
                    }
                } else if is_up {
                    let no_mods = !ctrl && !alt && !shift;
                    let elapsed_ms = st
                        .win_down_at
                        .map(|t| t.elapsed().as_millis())
                        .unwrap_or(9999);
                    let pure_tap = st.win_down
                        && !st.other_key
                        && no_mods
                        && INTERCEPT_WIN_TAP.load(Ordering::Relaxed);
                    st.win_down = false;
                    st.other_key = false;
                    st.win_down_at = None;
                    drop(st);
                    if pure_tap {
                        enqueue_mask(MaskCmd::MaskAndWinUp(vk));
                        if elapsed_ms < 750 {
                            emit(HotkeyEvent::WinTap);
                        }
                        return LRESULT(1);
                    }
                }
                return CallNextHookEx(None, code, wparam, lparam);
            }

            {
                let mut st = st_lock.lock();
                if st.win_down && !key_down(VK_LWIN.0 as i32) && !key_down(VK_RWIN.0 as i32) {
                    st.win_down = false;
                    st.other_key = false;
                    st.swallowed_key = 0;
                }
                if is_up && st.swallowed_key != 0 && vk == st.swallowed_key {
                    st.swallowed_key = 0;
                    return LRESULT(1);
                }
                if st.win_down && is_down {
                    st.other_key = true;
                    if st.swallowed_key != 0 && vk == st.swallowed_key {
                        return LRESULT(1);
                    }
                    if !shift && !ctrl && !alt && vk == b'A' as u16 && INTERCEPT_WIN_A.load(Ordering::Relaxed) {
                        st.swallowed_key = vk;
                        drop(st);
                        enqueue_mask(MaskCmd::MaskOnly);
                        emit(HotkeyEvent::WinA);
                        return LRESULT(1);
                    }
                    // Let all other Win+Key combos (Win+D, Win+E, Win+R, Win+Shift+S...) pass natively!
                    return CallNextHookEx(None, code, wparam, lparam);
                }
            }

            // 3. MacDesk Global Hotkeys
            if is_down {
                let mut ev: Option<HotkeyEvent> = None;
                // Defaults swapped with StageWall for the launchpad shortcut.
                if alt && !ctrl && !shift && vk == VK_SPACE.0 {
                    ev = Some(HotkeyEvent::ToggleLaunchpad);
                } else if alt && !ctrl && !shift && vk == VK_OEM_3.0 {
                    ev = Some(HotkeyEvent::ToggleSwitcher);
                } else if alt && !ctrl && !shift && vk == VK_F1.0 {
                    ev = Some(HotkeyEvent::ToggleStageWall);
                } else if alt && shift && !ctrl && vk == b'C' as u16 {
                    ev = Some(HotkeyEvent::StartColorPicker);
                } else if alt && !ctrl && !shift && vk == b'T' as u16 {
                    ev = Some(HotkeyEvent::ToggleTaskbar);
                } else if ctrl && alt && !shift {
                    ev = match vk {
                        x if x == VK_LEFT.0 => Some(HotkeyEvent::SnapLeft),
                        x if x == VK_RIGHT.0 => Some(HotkeyEvent::SnapRight),
                        x if x == VK_UP.0 => Some(HotkeyEvent::SnapTop),
                        x if x == VK_DOWN.0 => Some(HotkeyEvent::SnapBottom),
                        x if x == b'C' as u16 => Some(HotkeyEvent::SnapCenter),
                        x if x == VK_RETURN.0 => Some(HotkeyEvent::SnapMaximize),
                        x if x == b'T' as u16 => Some(HotkeyEvent::PinActiveTop),
                        _ => None,
                    };
                }

                if let Some(event) = ev {
                    emit(event);
                    return LRESULT(1);
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

pub fn configure_hook_flags(intercept_vol: bool, intercept_win_tap: bool, intercept_win_a: bool) {
    INTERCEPT_VOL.store(intercept_vol, Ordering::Relaxed);
    INTERCEPT_WIN_TAP.store(intercept_win_tap, Ordering::Relaxed);
    INTERCEPT_WIN_A.store(intercept_win_a, Ordering::Relaxed);
}

/// Spawns:
/// 1) Dedicated ultra-fast Win32 message thread for `WH_KEYBOARD_LL` (<5µs callback),
/// 2) Dedicated async `SendInput` mask thread so `SendInput` never blocks or re-enters inside the hook.
pub fn spawn_keyboard_hook_thread(tx: Sender<HotkeyEvent>) {
    let lock = HOOK_TX.get_or_init(|| Mutex::new(None));
    *lock.lock() = Some(tx);

    // Re-entry guard (same pattern as osd_suppress::ensure_osd_hook_thread):
    // a second call only redirects events to the new sender above, it must
    // not install a second WH_KEYBOARD_LL hook or mask thread.
    if HOOK_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }

    let (mtx, mrx) = unbounded::<MaskCmd>();
    let mlock = MASK_TX.get_or_init(|| Mutex::new(None));
    *mlock.lock() = Some(mtx);

    let mask_spawn = std::thread::Builder::new()
        .name("macdesk-keymask".into())
        .spawn(move || {
            while let Ok(cmd) = mrx.recv() {
                match cmd {
                    MaskCmd::MaskOnly => {
                        send_key_inputs(&[(VK_MASK, false), (VK_MASK, true)]);
                    }
                    MaskCmd::MaskAndWinUp(win_vk) => {
                        send_key_inputs(&[(VK_MASK, false), (VK_MASK, true), (win_vk, true)]);
                    }
                }
            }
        });
    if mask_spawn.is_err() {
        HOOK_STARTED.store(false, Ordering::SeqCst);
        return;
    }

    let hook_spawn = std::thread::Builder::new()
        .name("macdesk-keyhook".into())
        .spawn(move || unsafe {
            let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0)
            else {
                HOOK_STARTED.store(false, Ordering::SeqCst);
                return;
            };
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWindowsHookEx(hook);
            HOOK_STARTED.store(false, Ordering::SeqCst);
        });
    if hook_spawn.is_err() {
        HOOK_STARTED.store(false, Ordering::SeqCst);
    }
}
