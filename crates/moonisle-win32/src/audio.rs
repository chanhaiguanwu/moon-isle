use crate::util::{friendly_app_name, to_wide};
use moonisle_core::state::{AudioAppSession, AudioDeviceInfo, AudioState};
use std::collections::HashMap;
use windows::core::{GUID, HRESULT, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, PROPERTYKEY};
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{
    eConsole, eMultimedia, eRender, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[windows_core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: windows_core::IUnknown {
    fn get_mix_format(&self, _id: PCWSTR, _fmt: *mut *mut core::ffi::c_void) -> HRESULT;
    fn get_device_format(
        &self,
        _id: PCWSTR,
        _default: i32,
        _fmt: *mut *mut core::ffi::c_void,
    ) -> HRESULT;
    fn reset_device_format(&self, _id: PCWSTR) -> HRESULT;
    fn set_device_format(
        &self,
        _id: PCWSTR,
        _ep_fmt: *const core::ffi::c_void,
        _mix_fmt: *const core::ffi::c_void,
    ) -> HRESULT;
    fn get_processing_period(
        &self,
        _id: PCWSTR,
        _default: i32,
        _def_p: *mut i64,
        _min_p: *mut i64,
    ) -> HRESULT;
    fn set_processing_period(&self, _id: PCWSTR, _period: *const i64) -> HRESULT;
    fn get_share_mode(&self, _id: PCWSTR, _mode: *mut core::ffi::c_void) -> HRESULT;
    fn set_share_mode(&self, _id: PCWSTR, _mode: *const core::ffi::c_void) -> HRESULT;
    fn get_property_value(
        &self,
        _id: PCWSTR,
        _key: *const PROPERTYKEY,
        _val: *mut core::ffi::c_void,
    ) -> HRESULT;
    fn set_property_value(
        &self,
        _id: PCWSTR,
        _key: *const PROPERTYKEY,
        _val: *const core::ffi::c_void,
    ) -> HRESULT;
    fn set_default_endpoint(&self, device_id: PCWSTR, role: i32) -> HRESULT;
    fn set_endpoint_visibility(&self, _id: PCWSTR, _visible: i32) -> HRESULT;
}

fn ensure_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn read_device_friendly_name(
    dev: &windows::Win32::Media::Audio::IMMDevice,
    fallback: &str,
) -> String {
    unsafe {
        let Ok(store) = dev.OpenPropertyStore(STGM_READ) else {
            return fallback.to_string();
        };
        let Ok(mut pv) = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) else {
            return fallback.to_string();
        };
        let s = pv.to_string();
        let _ = PropVariantClear(&mut pv);
        if s.is_empty() {
            fallback.to_string()
        } else {
            s
        }
    }
}

fn read_device_id(dev: &windows::Win32::Media::Audio::IMMDevice) -> String {
    unsafe {
        let Ok(id_ptr) = dev.GetId() else {
            return String::new();
        };
        let s = id_ptr.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id_ptr.0 as *const _));
        s
    }
}

fn exe_path_for_pid(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .is_ok();
        let _ = CloseHandle(h);
        if ok {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

pub fn query_audio_state() -> AudioState {
    ensure_com();
    let mut state = AudioState {
        volume: 50,
        muted: false,
        device_name: "扬声器".into(),
        ..Default::default()
    };

    unsafe {
        let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return state;
        };

        if let Ok(default_dev) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
            state.default_id = read_device_id(&default_dev);
            state.device_name = read_device_friendly_name(&default_dev, "扬声器");

            if let Ok(ep_vol) = default_dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                if let Ok(scalar) = ep_vol.GetMasterVolumeLevelScalar() {
                    state.volume = (scalar * 100.0).round().clamp(0.0, 100.0) as u8;
                }
                if let Ok(muted) = ep_vol.GetMute() {
                    state.muted = muted.as_bool();
                }
            }

            // Per-app audio sessions
            if let Ok(mgr) = default_dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) {
                if let Ok(se) = mgr.GetSessionEnumerator() {
                    let count = se.GetCount().unwrap_or(0);
                    let mut grouped: HashMap<String, AudioAppSession> = HashMap::new();
                    for i in 0..count {
                        let Ok(ctrl) = se.GetSession(i) else { continue };
                        let Ok(ctrl2): windows::core::Result<IAudioSessionControl2> = ctrl.cast()
                        else {
                            continue;
                        };
                        let pid = ctrl2.GetProcessId().unwrap_or(0);
                        if pid == 0 {
                            continue;
                        }
                        let exe = exe_path_for_pid(pid);
                        let name = friendly_app_name(&exe, &format!("PID {pid}"));
                        let key = if exe.is_empty() {
                            format!("pid:{pid}")
                        } else {
                            exe.to_ascii_lowercase()
                        };

                        let (vol, muted) = ctrl
                            .cast::<ISimpleAudioVolume>()
                            .ok()
                            .map(|sv| {
                                let v = sv
                                    .GetMasterVolume()
                                    .map(|x| (x * 100.0).round().clamp(0.0, 100.0) as u8)
                                    .unwrap_or(100);
                                let m = sv.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                                (v, m)
                            })
                            .unwrap_or((100, false));
                        let peak = ctrl
                            .cast::<IAudioMeterInformation>()
                            .ok()
                            .and_then(|m| m.GetPeakValue().ok())
                            .unwrap_or(0.0);

                        grouped
                            .entry(key.clone())
                            .and_modify(|e| {
                                e.peak = e.peak.max(peak);
                            })
                            .or_insert(AudioAppSession {
                                key,
                                pid,
                                name,
                                volume: vol,
                                muted,
                                peak,
                            });
                    }
                    let mut sessions: Vec<AudioAppSession> = grouped.into_values().collect();
                    sessions.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                    state.sessions = sessions;
                }
            }
        }

        // Enumerate active render devices
        if let Ok(coll) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
            let count = coll.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(dev) = coll.Item(i) else { continue };
                let id = read_device_id(&dev);
                let name = read_device_friendly_name(&dev, "音频设备");
                let is_default = !state.default_id.is_empty() && id == state.default_id;
                state.devices.push(AudioDeviceInfo {
                    id,
                    name,
                    is_default,
                });
            }
        }
    }

    state
}

pub fn set_master_volume(pct: u8) {
    ensure_com();
    unsafe {
        let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return;
        };
        if let Ok(dev) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
            if let Ok(ep) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                let scalar = (pct.min(100) as f32) / 100.0;
                let _ = ep.SetMasterVolumeLevelScalar(scalar, std::ptr::null());
                if pct > 0 {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
            }
        }
    }
}

pub fn step_master_volume(delta: i32) -> (u8, bool) {
    let cur = query_audio_state();
    let next = (cur.volume as i32 + delta).clamp(0, 100) as u8;
    set_master_volume(next);
    (next, next == 0)
}

pub fn toggle_master_mute() -> (u8, bool) {
    ensure_com();
    unsafe {
        let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return (50, false);
        };
        if let Ok(dev) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
            if let Ok(ep) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                let cur_m = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                let _ = ep.SetMute(!cur_m, std::ptr::null());
                let vol = ep
                    .GetMasterVolumeLevelScalar()
                    .map(|x| (x * 100.0).round().clamp(0.0, 100.0) as u8)
                    .unwrap_or(50);
                return (vol, !cur_m);
            }
        }
    }
    (50, false)
}

pub fn set_default_audio_device(device_id: &str) -> bool {
    ensure_com();
    unsafe {
        let Ok(policy): windows::core::Result<IPolicyConfig> =
            CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)
        else {
            return false;
        };
        let wide = to_wide(device_id);
        let r1 = policy.set_default_endpoint(PCWSTR(wide.as_ptr()), eConsole.0);
        let r2 = policy.set_default_endpoint(PCWSTR(wide.as_ptr()), eMultimedia.0);
        r1.is_ok() || r2.is_ok()
    }
}

pub fn set_app_session_volume(app_key: &str, pct: u8, mute: Option<bool>) {
    ensure_com();
    unsafe {
        let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return;
        };
        let Ok(dev) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) else {
            return;
        };
        let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return;
        };
        let Ok(se) = mgr.GetSessionEnumerator() else {
            return;
        };
        let count = se.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(ctrl) = se.GetSession(i) else { continue };
            let Ok(ctrl2): windows::core::Result<IAudioSessionControl2> = ctrl.cast() else {
                continue;
            };
            let pid = ctrl2.GetProcessId().unwrap_or(0);
            if pid == 0 {
                continue;
            }
            let exe = exe_path_for_pid(pid);
            let key = if exe.is_empty() {
                format!("pid:{pid}")
            } else {
                exe.to_ascii_lowercase()
            };
            if key == app_key {
                if let Ok(sv) = ctrl.cast::<ISimpleAudioVolume>() {
                    if let Some(m) = mute {
                        let _ = sv.SetMute(m, std::ptr::null());
                    } else {
                        let _ = sv.SetMasterVolume((pct.min(100) as f32) / 100.0, std::ptr::null());
                    }
                }
            }
        }
    }
}

#[windows_core::implement(windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolumeCallback)]
struct VolumeCallback {
    tx: crossbeam_channel::Sender<(u8, bool)>,
}

impl windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolumeCallback_Impl
    for VolumeCallback_Impl
{
    fn OnNotify(
        &self,
        pnotify: *mut windows::Win32::Media::Audio::AUDIO_VOLUME_NOTIFICATION_DATA,
    ) -> windows::core::Result<()> {
        if !pnotify.is_null() {
            let data = unsafe { &*pnotify };
            let pct = (data.fMasterVolume * 100.0).round().clamp(0.0, 100.0) as u8;
            let muted = data.bMuted.as_bool();
            let _ = self.tx.try_send((pct, muted));
        }
        Ok(())
    }
}

/// Spawns a zero-CPU CoreAudio `IAudioEndpointVolumeCallback` listener thread so ANY volume change
/// (Fn keys, USB volume knobs, Bluetooth headset buttons, or OS mixer) instantly triggers MacDesk OSD!
pub fn spawn_volume_callback_thread(
    tx: crossbeam_channel::Sender<(u8, bool)>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    std::thread::Builder::new()
        .name("macdesk-vol-cb".into())
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return;
            };
            let Ok(dev) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) else {
                return;
            };
            let Ok(ep) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) else {
                return;
            };
            let cb: windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolumeCallback =
                VolumeCallback { tx }.into();
            if ep.RegisterControlChangeNotify(&cb).is_err() {
                return;
            }
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            let _ = ep.UnregisterControlChangeNotify(&cb);
        })
        .ok();
}
