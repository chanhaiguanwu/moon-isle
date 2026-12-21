use crate::util::to_wide;
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{LoadIconW, IDI_APPLICATION};

/// Manages MoonIsle's own system tray icon so users can configure or exit cleanly.
pub struct OwnTrayIcon {
    hwnd: HWND,
    uid: u32,
    added: bool,
}

impl OwnTrayIcon {
    pub fn add(hwnd: HWND, callback_msg: u32, tip: &str) -> Self {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 0x4D49,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: callback_msg,
            ..Default::default()
        };
        unsafe {
            let embedded = GetModuleHandleW(None)
                .ok()
                .and_then(|hmod| LoadIconW(Some(hmod.into()), PCWSTR(1 as *const u16)).ok());
            if let Some(icon) = embedded {
                nid.hIcon = icon;
            } else if let Ok(icon) = LoadIconW(None, IDI_APPLICATION) {
                nid.hIcon = icon;
            }
        }
        let wide = to_wide(tip);
        let n = wide.len().min(nid.szTip.len());
        nid.szTip[..n].copy_from_slice(&wide[..n]);
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() };
        Self {
            hwnd,
            uid: 0x4D49,
            added,
        }
    }
}

impl Drop for OwnTrayIcon {
    fn drop(&mut self) {
        if self.added {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: self.uid,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
        }
    }
}
