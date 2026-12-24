use crate::keyhook;
use crossbeam_channel::Sender;
use moonisle_core::state::InputOsdKind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, VK_CAPITAL, VK_NUMLOCK,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD, ITfInputProcessorProfileMgr,
    TF_INPUTPROCESSORPROFILE, TF_PROFILETYPE_INPUTPROCESSOR,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO,
    SMTO_ABORTIFHUNG, SMTO_ERRORONEXIT, SendMessageTimeoutW, WM_IME_CONTROL,
};

#[derive(Debug, Clone)]
pub struct InputEvent {
    pub kind: InputOsdKind,
    pub active: bool,
    pub label: String,
    pub badge: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImeState {
    pub context: (usize, usize),
    pub layout: usize,
    pub profile: Option<(u128, u128)>,
    pub native: Option<bool>,
}

impl ImeState {
    fn info(self) -> (&'static str, &'static str, bool) {
        if self.native == Some(false) {
            return ("输入法 · 英文", "EN", false);
        }
        match self.layout & 0x3ff {
            4 => ("输入法 · 中文", "中", true),
            9 => ("输入法 · 英文", "EN", false),
            17 => ("输入法 · 日语", "日", true),
            18 => ("输入法 · 韩语", "韩", true),
            _ => ("输入法已切换", "IM", true),
        }
    }

    pub fn read() -> Option<Self> {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return None;
            }
            let thread = GetWindowThreadProcessId(fg, None);
            let mut gui = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let focus = if GetGUIThreadInfo(thread, &mut gui).is_ok() && !gui.hwndFocus.0.is_null() {
                gui.hwndFocus
            } else {
                fg
            };
            let layout = GetKeyboardLayout(GetWindowThreadProcessId(focus, None)).0 as usize;
            let mut native = None;
            if [4, 17, 18].contains(&(layout & 0x3ff)) {
                let ime = ImmGetDefaultIMEWnd(focus);
                if !ime.0.is_null() {
                    let query = |cmd: usize| {
                        let mut val = 0usize;
                        let ok = SendMessageTimeoutW(
                            ime,
                            WM_IME_CONTROL,
                            WPARAM(cmd),
                            LPARAM(0),
                            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                            30,
                            Some(&mut val),
                        );
                        (ok.0 != 0).then_some(val)
                    };
                    native = query(0x0005).and_then(|open| {
                        if open == 0 {
                            Some(false)
                        } else {
                            query(0x0001).map(|mode| mode & 1 != 0)
                        }
                    });
                }
            }
            let profile = active_profile(layout);
            if GetForegroundWindow() != fg {
                return None;
            }
            let cur_focus = if GetGUIThreadInfo(thread, &mut gui).is_ok() && !gui.hwndFocus.0.is_null() {
                gui.hwndFocus
            } else {
                fg
            };
            if cur_focus != focus {
                return None;
            }
            Some(Self {
                context: (fg.0 as usize, focus.0 as usize),
                layout,
                profile,
                native,
            })
        }
    }
}

fn active_profile(layout: usize) -> Option<(u128, u128)> {
    thread_local! {
        static MGR: Option<ITfInputProcessorProfileMgr> = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER).ok()
        };
    }
    MGR.with(|mgr| unsafe {
        let mut profile = TF_INPUTPROCESSORPROFILE::default();
        mgr.as_ref()?
            .GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut profile)
            .ok()?;
        (profile.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR
            && profile.langid == layout as u16
            && (profile.hklSubstitute.0.is_null() || profile.hklSubstitute.0 as usize == layout))
            .then_some((profile.clsid.to_u128(), profile.guidProfile.to_u128()))
    })
}

pub struct ImeMonitor {
    last: Option<ImeState>,
}

impl ImeMonitor {
    pub fn new(initial: Option<ImeState>) -> Self {
        Self { last: initial }
    }

    pub fn observe(
        &mut self,
        next: Option<ImeState>,
        manual: bool,
    ) -> Option<(&'static str, &'static str, bool)> {
        let mut next = next.filter(|s| s.layout != 0)?;
        if self.last.is_some_and(|old| old.context != next.context) {
            self.last = Some(next);
            return None;
        }
        let changed = self.last.is_some_and(|old| {
            old.layout != next.layout
                || old.profile.zip(next.profile).is_some_and(|(a, b)| a != b)
                || old.native.zip(next.native).is_some_and(|(a, b)| a != b)
        });
        if let Some(old) = self.last.filter(|old| old.layout == next.layout) {
            if next.native.is_none() && !old.profile.zip(next.profile).is_some_and(|(a, b)| a != b) {
                next.native = old.native;
            }
            if next.profile.is_none() {
                next.profile = old.profile;
            }
        }
        self.last = Some(next);
        (changed && manual).then(|| next.info())
    }
}

fn toggled(vk: i32) -> bool {
    unsafe { (GetKeyState(vk) & 1) != 0 }
}

pub fn spawn_input_monitor(tx: Sender<InputEvent>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("moonisle-input".into())
        .spawn(move || {
            let mut last_caps = toggled(VK_CAPITAL.0 as i32);
            let mut last_num = toggled(VK_NUMLOCK.0 as i32);
            let mut ime_mon = ImeMonitor::new(ImeState::read());
            let mut last_gen = keyhook::input_event_gen();
            let mut last_poll = Instant::now();

            while !stop.load(Ordering::Relaxed) {
                let g = keyhook::input_event_gen();
                if g == last_gen && last_poll.elapsed() < Duration::from_millis(55) {
                    std::thread::sleep(Duration::from_millis(12));
                    continue;
                }
                last_gen = g;
                last_poll = Instant::now();

                let caps = toggled(VK_CAPITAL.0 as i32);
                if caps != last_caps {
                    last_caps = caps;
                    let _ = tx.send(InputEvent {
                        kind: InputOsdKind::CapsLock,
                        active: caps,
                        label: if caps {
                            "大写锁定 已开启".into()
                        } else {
                            "大写锁定 已关闭".into()
                        },
                        badge: if caps { "ABC".into() } else { "abc".into() },
                    });
                }

                let num = toggled(VK_NUMLOCK.0 as i32);
                if num != last_num {
                    last_num = num;
                    let _ = tx.send(InputEvent {
                        kind: InputOsdKind::NumLock,
                        active: num,
                        label: if num {
                            "数字键盘 已开启".into()
                        } else {
                            "数字键盘 已关闭".into()
                        },
                        badge: if num { "123".into() } else { "OFF".into() },
                    });
                }

                if let Some(state) = ImeState::read() {
                    let manual = keyhook::allows_ime_switch(state.context);
                    if let Some((label, badge, active)) = ime_mon.observe(Some(state), manual) {
                        keyhook::consume_ime_switch();
                        let _ = tx.send(InputEvent {
                            kind: InputOsdKind::ImeSwitch,
                            active,
                            label: label.into(),
                            badge: badge.into(),
                        });
                    }
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zh(native: Option<bool>) -> ImeState {
        ImeState {
            context: (1, 11),
            layout: 0xe0200804,
            profile: Some((1, 2)),
            native,
        }
    }

    #[test]
    fn ime_monitor_ignores_focus_changes_and_automatic_resets() {
        let mut mon = ImeMonitor::new(Some(zh(Some(true))));
        // Same window, no manual key -> silent
        assert_eq!(mon.observe(Some(zh(Some(false))), false), None);
        // Same window, manual key -> reports Chinese
        assert_eq!(mon.observe(Some(zh(Some(true))), true), Some(("输入法 · 中文", "中", true)));
        // Switch focus window -> silent
        let other = ImeState { context: (2, 22), native: Some(false), ..zh(None) };
        assert_eq!(mon.observe(Some(other), true), None);
    }

    #[test]
    fn switch_keys_rules_reject_typing_chords_and_window_change() {
        let mut keys = keyhook::SwitchKeys::default();
        let now = Instant::now();
        let ctx = (1, 10);
        // Bare Shift allows IME switch
        keys.key(0xA0, true, ctx, now);
        keys.key(0xA0, false, ctx, now);
        assert!(keys.allows(ctx, now));
        assert!(!keys.allows((2, 20), now));

        // Shift+A must NOT allow IME switch
        let mut keys2 = keyhook::SwitchKeys::default();
        keys2.key(0xA0, true, ctx, now);
        keys2.key(0x41, true, ctx, now);
        keys2.key(0x41, false, ctx, now);
        keys2.key(0xA0, false, ctx, now);
        assert!(!keys2.allows(ctx, now));

        // Win+Space allows IME switch
        let mut keys3 = keyhook::SwitchKeys::default();
        keys3.key(0x5B, true, ctx, now);
        keys3.key(0x20, true, ctx, now);
        assert!(keys3.allows(ctx, now));
        assert!(!keys3.allows(ctx, now + Duration::from_millis(600)));
    }
}
