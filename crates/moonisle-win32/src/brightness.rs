use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, SetMonitorBrightness, PHYSICAL_MONITOR,
};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};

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
