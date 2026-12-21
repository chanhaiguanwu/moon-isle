use crate::util::to_wide;
use moonisle_core::state::SystemStats;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetSystemTimes};
use windows::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHQueryRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI,
    SHERB_NOSOUND, SHQUERYRBINFO,
};

pub struct StatsSampler {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    prev_rx: u64,
    prev_tx: u64,
    prev_net_at: Option<Instant>,
}

impl Default for StatsSampler {
    fn default() -> Self {
        Self {
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            prev_rx: 0,
            prev_tx: 0,
            prev_net_at: None,
        }
    }
}

fn ft_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

impl StatsSampler {
    pub fn sample(&mut self, brightness: i32) -> SystemStats {
        let cpu_pct = self.sample_cpu();
        let (ram_pct, ram_used_gb, ram_total_gb) = sample_memory();
        let (has_battery, battery_pct, battery_charging) = sample_battery();
        let (net_rx_bps, net_tx_bps) = self.sample_net();
        let recycle_count = query_recycle_bin_count();
        let process_mem_mb = query_self_private_mb();

        SystemStats {
            cpu_pct,
            ram_pct,
            ram_used_gb,
            ram_total_gb,
            battery_pct,
            battery_charging,
            has_battery,
            net_rx_bps,
            net_tx_bps,
            brightness,
            recycle_count,
            process_mem_mb,
        }
    }

    fn sample_cpu(&mut self) -> u8 {
        unsafe {
            let mut idle = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_err() {
                return 0;
            }
            let i = ft_to_u64(idle);
            let k = ft_to_u64(kernel);
            let u = ft_to_u64(user);
            let pct = if self.prev_kernel > 0 {
                let di = i.saturating_sub(self.prev_idle);
                let dk = k.saturating_sub(self.prev_kernel);
                let du = u.saturating_sub(self.prev_user);
                let total = dk + du;
                if total > 0 {
                    (((total.saturating_sub(di)) as f64 / total as f64) * 100.0)
                        .clamp(0.0, 100.0) as u8
                } else {
                    0
                }
            } else {
                0
            };
            self.prev_idle = i;
            self.prev_kernel = k;
            self.prev_user = u;
            pct
        }
    }

    fn sample_net(&mut self) -> (u64, u64) {
        let mut rx_total = 0u64;
        let mut tx_total = 0u64;
        unsafe {
            let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
            if GetIfTable2(&mut table_ptr).is_ok() && !table_ptr.is_null() {
                let count = (*table_ptr).NumEntries as usize;
                let rows: &[MIB_IF_ROW2] =
                    std::slice::from_raw_parts((*table_ptr).Table.as_ptr(), count);
                for row in rows {
                    // Skip software loopback (type 24) & tunnel (131)
                    if row.Type == 24 || row.Type == 131 {
                        continue;
                    }
                    if row.OperStatus.0 == 1 {
                        rx_total = rx_total.saturating_add(row.InOctets);
                        tx_total = tx_total.saturating_add(row.OutOctets);
                    }
                }
                FreeMibTable(table_ptr as *const _);
            }
        }
        let now = Instant::now();
        let res = if let Some(prev_at) = self.prev_net_at {
            let dt = now.duration_since(prev_at).as_secs_f64().max(0.1);
            let drx = rx_total.saturating_sub(self.prev_rx);
            let dtx = tx_total.saturating_sub(self.prev_tx);
            ((drx as f64 / dt) as u64, (dtx as f64 / dt) as u64)
        } else {
            (0, 0)
        };
        self.prev_rx = rx_total;
        self.prev_tx = tx_total;
        self.prev_net_at = Some(now);
        res
    }
}

fn sample_memory() -> (u8, f32, f32) {
    unsafe {
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut ms).is_ok() {
            let total = ms.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            let used =
                (ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys)) as f64 / (1024.0 * 1024.0 * 1024.0);
            return (ms.dwMemoryLoad as u8, used as f32, total as f32);
        }
    }
    (0, 0.0, 0.0)
}

fn sample_battery() -> (bool, u8, bool) {
    unsafe {
        let mut sps = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut sps).is_ok() {
            let no_bat = (sps.BatteryFlag & 128) != 0 || sps.BatteryLifePercent == 255;
            if no_bat {
                return (false, 100, true);
            }
            let charging = sps.ACLineStatus == 1;
            return (true, sps.BatteryLifePercent.min(100), charging);
        }
    }
    (false, 100, true)
}

pub fn query_recycle_bin_count() -> u64 {
    unsafe {
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            ..Default::default()
        };
        if SHQueryRecycleBinW(PCWSTR::null(), &mut info).is_ok() {
            info.i64NumItems.max(0) as u64
        } else {
            0
        }
    }
}

pub fn empty_recycle_bin() {
    unsafe {
        let _ = SHEmptyRecycleBinW(
            None,
            PCWSTR::null(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        );
    }
}

pub fn query_self_private_mb() -> f32 {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut _,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
        .is_ok()
        {
            return (pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)) as f32;
        }
    }
    0.0
}

pub fn trim_self_working_set() {
    unsafe {
        let _ = windows::Win32::System::ProcessStatus::K32EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Checks Windows CapabilityAccessManager registry for active microphone/webcam usage.
pub fn check_privacy_in_use() -> (bool, bool) {
    let mic = check_capability_active("microphone");
    let cam = check_capability_active("webcam");
    (mic, cam)
}

fn check_capability_active(cap: &str) -> bool {
    let base = format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\{cap}"
    );
    check_cap_key(&base) || check_cap_key(&format!("{base}\\NonPackaged"))
}

fn check_cap_key(subkey_str: &str) -> bool {
    unsafe {
        let subkey = to_wide(subkey_str);
        let mut root = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut root,
        )
        .is_err()
        {
            return false;
        }

        let mut active = false;
        let mut idx = 0u32;
        let mut name_buf = [0u16; 256];
        let val_stop = to_wide("LastUsedTimeStop");
        let val_start = to_wide("LastUsedTimeStart");

        loop {
            let mut name_len = name_buf.len() as u32;
            if RegEnumKeyExW(
                root,
                idx,
                Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
            .is_err()
            {
                break;
            }
            idx += 1;

            let mut child = HKEY::default();
            if RegOpenKeyExW(
                root,
                PCWSTR(name_buf.as_ptr()),
                Some(0),
                KEY_READ,
                &mut child,
            )
            .is_ok()
            {
                let mut start_val: u64 = 0;
                let mut stop_val: u64 = 1;
                let mut sz = 8u32;
                let ok1 = RegQueryValueExW(
                    child,
                    PCWSTR(val_start.as_ptr()),
                    None,
                    None,
                    Some(&mut start_val as *mut u64 as *mut u8),
                    Some(&mut sz),
                )
                .is_ok();
                sz = 8;
                let ok2 = RegQueryValueExW(
                    child,
                    PCWSTR(val_stop.as_ptr()),
                    None,
                    None,
                    Some(&mut stop_val as *mut u64 as *mut u8),
                    Some(&mut sz),
                )
                .is_ok();
                let _ = RegCloseKey(child);
                if ok1 && ok2 && start_val > 0 && stop_val == 0 {
                    active = true;
                    break;
                }
            }
        }
        let _ = RegCloseKey(root);
        active
    }
}
