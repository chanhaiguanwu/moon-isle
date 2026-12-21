use crossbeam_channel::Sender;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, SetMonitorBrightness, PHYSICAL_MONITOR,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, POINT};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

const IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS: u32 = 0x0023_0498;
const IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS: u32 = 0x0023_049C;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct DisplayBrightness {
    display_policy: u8, // 1 = AC, 2 = DC, 3 = BOTH
    ac_brightness: u8,
    dc_brightness: u8,
}

fn open_lcd_handle(write: bool) -> Option<HANDLE> {
    let path: Vec<u16> = "\\\\.\\LCD\0".encode_utf16().collect();
    let access = if write {
        GENERIC_READ.0 | GENERIC_WRITE.0
    } else {
        GENERIC_READ.0
    };
    unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()
        .filter(|h| !h.is_invalid())
    }
}

fn read_lcd_handle_brightness(handle: HANDLE) -> Option<u8> {
    let mut out = DisplayBrightness::default();
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS,
            None,
            0,
            Some(&mut out as *mut DisplayBrightness as *mut _),
            std::mem::size_of::<DisplayBrightness>() as u32,
            Some(&mut returned),
            None,
        )
        .is_ok()
    };
    if !ok || returned < 3 {
        return None;
    }
    let val = match out.display_policy {
        1 => out.ac_brightness,
        2 => out.dc_brightness,
        _ => {
            let mut ps = SYSTEM_POWER_STATUS::default();
            let on_ac = unsafe { GetSystemPowerStatus(&mut ps).is_ok() } && ps.ACLineStatus == 1;
            if on_ac {
                out.ac_brightness
            } else {
                out.dc_brightness
            }
        }
    };
    Some(val.min(100))
}

/// Queries built-in laptop LCD panel brightness in [0, 100], or returns -1 if unavailable.
pub fn query_lcd_brightness() -> i32 {
    let Some(h) = open_lcd_handle(false) else {
        return -1;
    };
    let val = read_lcd_handle_brightness(h).map(|v| v as i32).unwrap_or(-1);
    unsafe {
        let _ = CloseHandle(h);
    }
    val
}

/// Sets built-in laptop LCD panel brightness in [0, 100].
pub fn set_lcd_brightness(pct: u8) -> bool {
    let pct = pct.min(100);
    let Some(h) = open_lcd_handle(true) else {
        return false;
    };
    let mut req = DisplayBrightness {
        display_policy: 3, // BOTH AC & DC
        ac_brightness: pct,
        dc_brightness: pct,
    };
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS,
            Some(&mut req as *mut DisplayBrightness as *mut _),
            std::mem::size_of::<DisplayBrightness>() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
        .is_ok()
    };
    unsafe {
        let _ = CloseHandle(h);
    }
    ok
}

/// Queries system display brightness in [0, 100]: tries built-in LCD IOCTL first, then DDC/CI.
pub fn query_system_brightness() -> i32 {
    let lcd = query_lcd_brightness();
    if lcd >= 0 {
        return lcd;
    }
    query_ddc_brightness()
}

/// Sets system display brightness in [0, 100]: tries built-in LCD IOCTL first, then DDC/CI.
pub fn set_system_brightness(pct: u8) -> bool {
    if set_lcd_brightness(pct) {
        return true;
    }
    set_ddc_brightness(pct)
}

/// Spawns a low-latency background monitor for display brightness changes (LCD IOCTL ~55ms, DDC fallback ~400ms).
pub fn spawn_brightness_monitor_thread(
    tx: Sender<u8>,
    shared_level: Arc<AtomicI32>,
    stop: Arc<AtomicBool>,
) {
    std::thread::Builder::new()
        .name("moonisle-bright".into())
        .spawn(move || {
            let mut lcd_handle = open_lcd_handle(false);
            let mut last = if let Some(h) = lcd_handle {
                read_lcd_handle_brightness(h).map(|v| v as i32).unwrap_or(-1)
            } else {
                query_ddc_brightness()
            };
            shared_level.store(last, Ordering::Relaxed);

            let mut reopen_ticks = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let sleep_ms = if lcd_handle.is_some() { 55 } else { 400 };
                std::thread::sleep(Duration::from_millis(sleep_ms));

                let cur = if let Some(h) = lcd_handle {
                    match read_lcd_handle_brightness(h) {
                        Some(v) => v as i32,
                        None => {
                            unsafe {
                                let _ = CloseHandle(h);
                            }
                            lcd_handle = open_lcd_handle(false);
                            lcd_handle
                                .and_then(read_lcd_handle_brightness)
                                .map(|v| v as i32)
                                .unwrap_or(-1)
                        }
                    }
                } else {
                    reopen_ticks = reopen_ticks.wrapping_add(1);
                    if reopen_ticks % 10 == 0 {
                        lcd_handle = open_lcd_handle(false);
                    }
                    if let Some(h) = lcd_handle {
                        read_lcd_handle_brightness(h).map(|v| v as i32).unwrap_or(-1)
                    } else {
                        query_ddc_brightness()
                    }
                };

                if cur >= 0 {
                    shared_level.store(cur, Ordering::Relaxed);
                    if last >= 0 && cur != last {
                        let _ = tx.send(cur as u8);
                    }
                    last = cur;
                }
            }

            if let Some(h) = lcd_handle {
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        })
        .ok();
}

/// Queries hardware monitor DDC/CI brightness in [0, 100], or returns -1 if unsupported.
pub fn query_ddc_brightness() -> i32 {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut count = 0u32;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count).is_err() || count == 0 {
            return -1;
        }
        let mut mons = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmon, &mut mons).is_err() {
            return -1;
        }
        let mut min_b = 0u32;
        let mut cur_b = 0u32;
        let mut max_b = 0u32;
        let res = if GetMonitorBrightness(mons[0].hPhysicalMonitor, &mut min_b, &mut cur_b, &mut max_b) != 0
            && max_b > min_b
        {
            (((cur_b.saturating_sub(min_b)) as f32 / (max_b - min_b) as f32) * 100.0)
                .round()
                .clamp(0.0, 100.0) as i32
        } else {
            -1
        };
        let _ = DestroyPhysicalMonitors(&mons);
        res
    }
}

/// Sets hardware monitor DDC/CI brightness in [0, 100].
pub fn set_ddc_brightness(pct: u8) -> bool {
    let pct = pct.min(100);
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut count = 0u32;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count).is_err() || count == 0 {
            return false;
        }
        let mut mons = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmon, &mut mons).is_err() {
            return false;
        }
        let mut ok = false;
        for m in &mons {
            let mut min_b = 0u32;
            let mut cur_b = 0u32;
            let mut max_b = 0u32;
            if GetMonitorBrightness(m.hPhysicalMonitor, &mut min_b, &mut cur_b, &mut max_b) != 0
                && max_b >= min_b
            {
                let val = min_b + (((max_b - min_b) as f32) * (pct as f32 / 100.0)).round() as u32;
                if SetMonitorBrightness(m.hPhysicalMonitor, val) != 0 {
                    ok = true;
                }
            }
        }
        let _ = DestroyPhysicalMonitors(&mons);
        ok
    }
}
