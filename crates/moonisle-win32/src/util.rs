use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, MAX_PATH};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn from_wide_slice(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

pub fn hwnd_from_isize(v: isize) -> HWND {
    HWND(v as *mut core::ffi::c_void)
}

pub fn hwnd_to_isize(h: HWND) -> isize {
    h.0 as isize
}

pub fn shell_open(target: &str, args: &str) {
    unsafe {
        let verb = to_wide("open");
        let file = to_wide(target);
        let params = to_wide(args);
        let p_ptr = if args.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(params.as_ptr())
        };
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            p_ptr,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn open_explorer(path: Option<&str>) {
    match path {
        Some(p) if !p.is_empty() => shell_open("explorer.exe", &format!("\"{p}\"")),
        _ => shell_open("explorer.exe", ""),
    }
}

pub fn open_recycle_bin() {
    shell_open("explorer.exe", "shell:RecycleBinFolder");
}

pub fn show_in_folder(path: &str) {
    shell_open("explorer.exe", &format!("/select,\"{path}\""));
}

pub fn friendly_app_name(exe_path: &str, title: &str) -> String {
    let stem = Path::new(exe_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let low = stem.to_ascii_lowercase();
    match low.as_str() {
        "explorer" => "文件资源管理器".into(),
        "msedge" => "Microsoft Edge".into(),
        "chrome" => "Google Chrome".into(),
        "firefox" => "Firefox".into(),
        "code" => "VS Code".into(),
        "wechat" | "weixin" => "微信".into(),
        "qq" | "qqnt" => "QQ".into(),
        "windowsterminal" | "wt" => "终端".into(),
        "powershell" | "pwsh" => "PowerShell".into(),
        "notepad" => "记事本".into(),
        "cloudmusic" => "网易云音乐".into(),
        "qqmusic" => "QQ 音乐".into(),
        "bodian_pc" => "波点音乐".into(),
        "feishu" | "lark" => "飞书".into(),
        "dingtalk" => "钉钉".into(),
        "steam" => "Steam".into(),
        "taskmgr" => "任务管理器".into(),
        "systemsettings" => "系统设置".into(),
        _ if !stem.is_empty() => {
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => title.to_string(),
            }
        }
        _ => title.to_string(),
    }
}

pub fn is_os_dark_mode() -> bool {
    unsafe {
        let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let val_name = to_wide("AppsUseLightTheme");
        let mut data: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok && data == 0
    }
}

pub fn set_os_dark_mode(dark: bool) -> bool {
    unsafe {
        let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_WRITE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let val: u32 = if dark { 0 } else { 1 };
        let bytes = val.to_le_bytes();
        let k1 = to_wide("AppsUseLightTheme");
        let k2 = to_wide("SystemUsesLightTheme");
        let r1 = RegSetValueExW(hkey, PCWSTR(k1.as_ptr()), Some(0), REG_DWORD, Some(&bytes)).is_ok();
        let r2 = RegSetValueExW(hkey, PCWSTR(k2.as_ptr()), Some(0), REG_DWORD, Some(&bytes)).is_ok();
        let _ = RegCloseKey(hkey);
        r1 && r2
    }
}

pub fn set_launch_at_login(enabled: bool) -> bool {
    unsafe {
        let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_WRITE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let name = to_wide("MacDeskNative");
        let ok = if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.display());
                let w = to_wide(&cmd);
                let bytes = std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2);
                RegSetValueExW(hkey, PCWSTR(name.as_ptr()), Some(0), REG_SZ, Some(bytes)).is_ok()
            } else {
                false
            }
        } else {
            use windows::Win32::System::Registry::RegDeleteValueW;
            let _ = RegDeleteValueW(hkey, PCWSTR(name.as_ptr()));
            true
        };
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub fn get_current_wallpaper_path() -> String {
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        };
        let mut buf = vec![0u16; MAX_PATH as usize * 2];
        if SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            from_wide_slice(&buf)
        } else {
            String::new()
        }
    }
}

pub fn pwstr_to_string(p: PWSTR) -> String {
    if p.0.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while *p.0.add(len) != 0 && len < 4096 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len))
    }
}
