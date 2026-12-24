use crossbeam_channel::{bounded, Sender, TrySendError};
use moonisle_core::state::{BluetoothDeviceInfo, BtDeviceKind};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{GUID, HSTRING, Interface, PCWSTR, RuntimeType};
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCommunicationStatus, GattDeviceService,
};
use windows::Devices::Bluetooth::{
    BluetoothCacheMode, BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice,
};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Foundation::IPropertyValue;
use windows::Storage::Streams::DataReader;
use windows_collections::IIterable;
use windows_future::{AsyncStatus, IAsyncOperation};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
    SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPROPTYPE, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID,
    DEVPROP_TYPE_UINT32,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

const FRESH_FOR: Duration = Duration::from_secs(180);
const POLL_INTERVAL: Duration = Duration::from_secs(60);
const DISCOVER_INTERVAL: Duration = Duration::from_secs(2);
const BLUETOOTH_MAJOR_CLASS: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
const BLUETOOTH_LE_CATEGORY: &str = "System.Devices.Aep.Bluetooth.Le.Appearance.Category";
const BATTERY_SERVICE_UUID: u128 = 0x0000_180f_0000_1000_8000_0080_5f9b_34fb;
const BATTERY_LEVEL_UUID: u128 = 0x0000_2a19_0000_1000_8000_0080_5f9b_34fb;
const BATTERY_STATUS_UUID: u128 = 0x0000_2bed_0000_1000_8000_0080_5f9b_34fb;

pub fn classify_device_kind(name: &str, classic: bool, class: Option<u32>) -> BtDeviceKind {
    use BtDeviceKind::*;
    if class.is_some_and(|c| {
        if classic {
            (c >> 8) & 0x1f == 2
        } else {
            c >> 6 == 1
        }
    }) {
        return Phone;
    }
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let word = |w: &str| words.contains(&w);
    let any = |list: &[&str]| list.iter().any(|s| lower.contains(s));

    if lower.contains("airpods") {
        return if word("max") { Headphones } else { Earbuds };
    }
    if lower.contains("freebuds")
        || word("wf")
        || any(&["earbuds", "buds", "earphones", "openfit", "opendots", "freeclip", "入耳", "耳夹"])
    {
        return Earbuds;
    }
    if word("wh")
        || any(&["shokz", "aftershokz", "openmove", "openrun", "openswim", "骨传导"])
    {
        return Headphones;
    }
    if any(&["mouse", "鼠标", "trackpad", "touchpad", "触控板"]) {
        return Mouse;
    }
    if any(&["keyboard", "键盘"]) {
        return Keyboard;
    }
    if any(&["gamepad", "controller", "dualsense", "dualshock", "joy-con", "joycon", "手柄"]) {
        return Gamepad;
    }
    if any(&["speaker", "soundlink", "音箱", "音响"]) {
        return Speaker;
    }
    if any(&["手表", "手环"]) || word("band") || words.iter().any(|w| w.starts_with("watch")) {
        return Watch;
    }
    if let Some(c) = class {
        if classic {
            let minor = (c >> 2) & 0x3f;
            match (c >> 8) & 0x1f {
                4 => {
                    return match minor {
                        5 | 7 | 10 => Speaker,
                        _ => Headphones,
                    };
                }
                5 => {
                    return match ((c >> 6) & 3, (c >> 2) & 0xf) {
                        (1 | 3, _) => Keyboard,
                        (2, _) => Mouse,
                        (_, 1 | 2) => Gamepad,
                        _ => Other,
                    };
                }
                7 if minor == 1 => return Watch,
                _ => {}
            }
        } else {
            match (c >> 6, c & 0x3f) {
                (15, 1) => return Keyboard,
                (15, 2 | 9) => return Mouse,
                (15, 3 | 4) => return Gamepad,
                (3, _) => return Watch,
                (33, _) => return Speaker,
                (37, 1) => return Earbuds,
                (37, _) => return Headphones,
                _ => {}
            }
        }
    }
    if any(&["headphone", "headset", "耳机"]) {
        return Headphones;
    }
    if lower.contains("iphone") || lower.contains("手机") || word("smartphone") {
        return Phone;
    }
    let xiaomi_phone = matches!(
        words.as_slice(),
        ["xiaomi" | "小米", model] | ["xiaomi" | "小米", model, "pro" | "ultra" | "lite"]
            if model.len() == 2 && model.bytes().all(|b| b.is_ascii_digit())
    );
    if xiaomi_phone {
        Phone
    } else {
        Other
    }
}

/// Parses Bluetooth BAS 1.1 Battery Level Status (`0x2BED`).
/// Returns `Some((level_opt, charging_opt, battery_present))`.
pub fn parse_bas_status(bytes: &[u8]) -> Option<(Option<u8>, Option<bool>, bool)> {
    let [flags, low, high, rest @ ..] = bytes else {
        return None;
    };
    let offset = if flags & 1 != 0 { 2 } else { 0 };
    let has_level = flags & 2 != 0;
    let length = offset + usize::from(has_level) + usize::from(flags & 4 != 0);
    if rest.len() < length {
        return None;
    }
    let power = u16::from_le_bytes([*low, *high]);
    let present = power & 1 != 0;
    let charging = match (power >> 5) & 3 {
        1 => Some(true),
        2 | 3 => Some(false),
        _ => None,
    };
    let level = has_level.then(|| rest[offset]).filter(|&v| v <= 100);
    Some((level, charging, present))
}

fn service_level(
    level: Option<u8>,
    status: Option<(Option<u8>, Option<bool>, bool)>,
) -> Option<(u8, Option<bool>)> {
    match status {
        Some((s_level, charging, true)) => Some((s_level.or(level)?, charging)),
        Some((_, _, false)) => None,
        None => Some((level?, None)),
    }
}

pub fn normalize_address(value: &str) -> Option<String> {
    let hex: String = value.chars().filter(|c| !matches!(c, ':' | '-')).collect();
    (hex.len() == 12 && hex.bytes().all(|c| c.is_ascii_hexdigit()) && hex != "000000000000")
        .then(|| hex.to_ascii_uppercase())
}

pub fn pnp_address(instance: &str) -> Option<String> {
    let upper = instance.to_ascii_uppercase();
    let mut parts = upper.split('\\');
    let (bus, hardware, inst) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let remote = match bus {
        "BTHENUM" | "BTHLE" if hardware.starts_with("DEV_") => &hardware[4..],
        "BTHLEDEVICE" if hardware.starts_with('{') => hardware.rsplit_once('_')?.1,
        "BTHENUM" if hardware.starts_with('{') => {
            let tail = inst.rsplit_once('&')?.1;
            let (addr, suffix) = tail.split_once("_C")?;
            if suffix.len() != 8 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            addr
        }
        _ => return None,
    };
    if remote.len() != 12 {
        return None;
    }
    normalize_address(remote)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadingSource {
    Windows,
    Gatt,
}

impl ReadingSource {
    fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows 设备电量",
            Self::Gatt => "蓝牙电池服务",
        }
    }
}

#[derive(Clone)]
struct Reading {
    percent: u8,
    charging: Option<bool>,
    source: ReadingSource,
    observed: Instant,
    active: bool,
}

#[derive(Clone)]
struct PnpNode {
    address: String,
    container: Option<String>,
    battery: Option<u8>,
    phone: bool,
}

#[derive(Clone)]
struct Endpoint {
    id: String,
    address: Option<String>,
    container: Option<String>,
    name: String,
    kind: BtDeviceKind,
    ble: bool,
}

impl Endpoint {
    fn aliases(&self) -> BTreeSet<String> {
        let mut s = BTreeSet::from([format!("ep:{}", self.id.to_ascii_uppercase())]);
        if let Some(addr) = self.address.as_deref().and_then(normalize_address) {
            s.insert(format!("mac:{addr}"));
        }
        if let Some(c) = self.container.as_ref().filter(|v| !v.is_empty()) {
            s.insert(format!("ctr:{}", c.to_ascii_uppercase()));
        }
        s
    }
}

#[derive(Clone)]
struct Target {
    endpoint: Endpoint,
    key: String,
    session: u64,
}

struct Sample {
    key: String,
    session: u64,
    percent: u8,
    charging: Option<bool>,
    source: ReadingSource,
    observed: Instant,
}

struct Entry {
    key: String,
    aliases: BTreeSet<String>,
    name: String,
    kind: BtDeviceKind,
    connected: bool,
    seen: bool,
    ble: bool,
    last_seen: Instant,
    session: u64,
    readings: Vec<Reading>,
}

#[derive(Default)]
struct Registry {
    entries: Vec<Entry>,
    endpoints: Vec<Endpoint>,
    generation: u64,
}

impl Registry {
    fn matching<'a>(
        &'a self,
        aliases: &'a BTreeSet<String>,
        kind: BtDeviceKind,
    ) -> impl Iterator<Item = (usize, &'a Entry)> {
        let same_id =
            |e: &Entry| e.aliases.intersection(aliases).any(|a| !a.starts_with("ctr:"));
        let is_phone = match kind {
            BtDeviceKind::Phone => true,
            BtDeviceKind::Other => self
                .entries
                .iter()
                .find(|e| same_id(e))
                .map_or_else(
                    || {
                        self.entries
                            .iter()
                            .any(|e| e.kind == BtDeviceKind::Phone && !e.aliases.is_disjoint(aliases))
                    },
                    |e| e.kind == BtDeviceKind::Phone,
                ),
            _ => false,
        };
        self.entries.iter().enumerate().filter(move |(_, e)| {
            if e.kind != BtDeviceKind::Other && (e.kind == BtDeviceKind::Phone) != is_phone {
                same_id(e)
            } else {
                !e.aliases.is_disjoint(aliases)
            }
        })
    }

    fn discover(&mut self, mut endpoints: Vec<Endpoint>, now: Instant) {
        endpoints.sort_by(|a, b| a.id.cmp(&b.id));
        for e in &mut self.entries {
            e.seen = false;
            e.ble = false;
        }
        for ep in &endpoints {
            let aliases = ep.aliases();
            let mut matches: Vec<usize> = self.matching(&aliases, ep.kind).map(|(i, _)| i).collect();
            if matches.is_empty() {
                self.generation += 1;
                let key = ep
                    .address
                    .as_deref()
                    .and_then(normalize_address)
                    .map(|m| format!("mac:{m}"))
                    .unwrap_or_else(|| format!("ep:{}", ep.id.to_ascii_uppercase()));
                self.entries.push(Entry {
                    key,
                    aliases,
                    name: ep.name.clone(),
                    kind: ep.kind,
                    connected: true,
                    seen: true,
                    ble: ep.ble,
                    last_seen: now,
                    session: self.generation,
                    readings: Vec::new(),
                });
                continue;
            }
            let first = matches.remove(0);
            for idx in matches.into_iter().rev() {
                let other = self.entries.remove(idx);
                let target = &mut self.entries[first];
                target.aliases.extend(other.aliases);
                target.ble |= other.ble;
                if other.kind == BtDeviceKind::Phone {
                    target.kind = BtDeviceKind::Phone;
                }
                for r in other.readings {
                    upsert_reading(&mut target.readings, r);
                }
            }
            let entry = &mut self.entries[first];
            if !entry.connected {
                self.generation += 1;
                entry.session = self.generation;
                entry.readings.retain(|r| r.source == ReadingSource::Windows);
                for r in &mut entry.readings {
                    r.active = false;
                }
            }
            if !entry.seen && !ep.name.trim().is_empty() {
                entry.name.clone_from(&ep.name);
            }
            entry.aliases.extend(aliases);
            entry.connected = true;
            entry.seen = true;
            entry.ble |= ep.ble;
            entry.last_seen = now;
            if entry.kind == BtDeviceKind::Other || ep.kind == BtDeviceKind::Phone {
                entry.kind = ep.kind;
            }
        }
        for e in &mut self.entries {
            e.connected = e.seen;
            if e.connected && !e.ble {
                e.readings.retain(|r| r.source != ReadingSource::Gatt);
            }
        }
        self.entries
            .retain(|e| e.connected || now.saturating_duration_since(e.last_seen) < Duration::from_secs(600));
        self.endpoints = endpoints;
    }

    fn targets(&self) -> Vec<Target> {
        self.endpoints
            .iter()
            .filter_map(|ep| {
                let aliases = ep.aliases();
                let (_, e) = self.matching(&aliases, ep.kind).find(|(_, e)| e.connected)?;
                (e.kind != BtDeviceKind::Phone).then(|| Target {
                    endpoint: ep.clone(),
                    key: e.key.clone(),
                    session: e.session,
                })
            })
            .collect()
    }

    fn ingest(&mut self, s: Sample) {
        if s.percent > 100 {
            return;
        }
        if let Some(e) = self
            .entries
            .iter_mut()
            .find(|e| e.key == s.key && e.session == s.session && e.connected)
        {
            if s.source == ReadingSource::Gatt && !e.ble {
                return;
            }
            upsert_reading(
                &mut e.readings,
                Reading {
                    percent: s.percent,
                    charging: s.charging,
                    source: s.source,
                    observed: s.observed,
                    active: true,
                },
            );
        }
    }

    fn snapshot(&self, now: Instant) -> Vec<BluetoothDeviceInfo> {
        let mut list: Vec<BluetoothDeviceInfo> = self
            .entries
            .iter()
            .filter(|e| e.connected && e.kind != BtDeviceKind::Phone)
            .map(|e| {
                let best = e.readings.iter().filter(|r| r.active).max_by_key(|r| {
                    let fresh = now.saturating_duration_since(r.observed) <= FRESH_FOR;
                    (fresh, fresh && r.source == ReadingSource::Gatt, r.observed)
                });
                BluetoothDeviceInfo {
                    id: e.key.clone(),
                    name: e.name.clone(),
                    kind: e.kind,
                    battery: best.map(|r| r.percent),
                    charging: best.and_then(|r| r.charging),
                    connected: true,
                    source: best.map(|r| r.source.label().to_string()).unwrap_or_default(),
                }
            })
            .collect();
        list.sort_by(|a, b| {
            a.battery
                .is_none()
                .cmp(&b.battery.is_none())
                .then_with(|| a.battery.unwrap_or(101).cmp(&b.battery.unwrap_or(101)))
                .then_with(|| a.name.cmp(&b.name))
        });
        list
    }
}

fn upsert_reading(list: &mut Vec<Reading>, r: Reading) {
    if let Some(old) = list.iter_mut().find(|o| o.source == r.source) {
        if r.observed >= old.observed {
            *old = r;
        }
    } else {
        list.push(r);
    }
}

struct Apartment;
impl Apartment {
    fn new() -> Option<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED).ok()? };
        Some(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

struct DeviceSet(HDEVINFO);
impl Drop for DeviceSet {
    fn drop(&mut self) {
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

struct BleHandle(BluetoothLEDevice);
impl Drop for BleHandle {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

struct GattServiceGuard(GattDeviceService);
impl Drop for GattServiceGuard {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

fn wait_async<T: RuntimeType + 'static>(
    op: windows::core::Result<IAsyncOperation<T>>,
    stop: &AtomicBool,
) -> Option<T> {
    let op = op.ok()?;
    let start = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) || start.elapsed() > Duration::from_secs(3) {
            let _ = op.Cancel();
            return None;
        }
        match op.Status().ok()? {
            AsyncStatus::Completed => return op.GetResults().ok(),
            AsyncStatus::Started => std::thread::sleep(Duration::from_millis(35)),
            _ => return None,
        }
    }
}

fn dev_property(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<(DEVPROPTYPE, Vec<u8>)> {
    let mut ty = DEVPROPTYPE::default();
    let mut buf = [0u8; 512];
    let mut size = 0u32;
    unsafe {
        SetupDiGetDevicePropertyW(set, data, key, &mut ty, Some(&mut buf), Some(&mut size), 0).ok()?;
    }
    Some((ty, buf.get(..size as usize)?.to_vec()))
}

fn scan_pnp_nodes() -> Option<Vec<PnpNode>> {
    const BATTERY_KEY: DEVPROPKEY = DEVPROPKEY {
        fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
        pid: 2,
    };
    const COD_KEY: DEVPROPKEY = DEVPROPKEY {
        fmtid: GUID::from_u128(0x2bd67d8b_8beb_48d5_87e0_6cda3428040a),
        pid: 10,
    };
    let set = DeviceSet(unsafe {
        SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_ALLCLASSES).ok()?
    });
    let mut nodes = Vec::new();
    for idx in 0..u32::MAX {
        let mut data = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInfo(set.0, idx, &mut data) }.is_err() {
            break;
        }
        let mut text = [0u16; 512];
        let mut size = 0u32;
        if unsafe { SetupDiGetDeviceInstanceIdW(set.0, &data, Some(&mut text), Some(&mut size)) }.is_err() {
            continue;
        }
        let instance =
            String::from_utf16_lossy(&text[..(size as usize).saturating_sub(1).min(text.len())]);
        let Some(address) = pnp_address(&instance) else {
            continue;
        };
        let upper = instance.to_ascii_uppercase();
        let root = upper.split('\\').nth(1).is_some_and(|s| s.starts_with("DEV_"));
        let classic_root = root && upper.starts_with("BTHENUM\\");
        let container = root
            .then(|| dev_property(set.0, &data, &DEVPKEY_Device_ContainerId))
            .flatten()
            .and_then(|(ty, bytes)| {
                (ty == DEVPROP_TYPE_GUID && bytes.len() == 16 && bytes.iter().any(|&b| b != 0))
                    .then(|| bytes.iter().map(|b| format!("{b:02X}")).collect())
            });
        let battery = dev_property(set.0, &data, &BATTERY_KEY)
            .and_then(|(ty, bytes)| (ty == DEVPROP_TYPE_BYTE && bytes.len() == 1).then(|| bytes[0]))
            .filter(|&v| v <= 100);
        let phone = classic_root
            && dev_property(set.0, &data, &COD_KEY)
                .and_then(|(ty, bytes)| {
                    (ty == DEVPROP_TYPE_UINT32 && bytes.len() == 4)
                        .then(|| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                })
                .is_some_and(|cod| (cod >> 8) & 0x1f == 2);
        nodes.push(PnpNode {
            address,
            container,
            battery,
            phone,
        });
    }
    Some(nodes)
}

fn uint16_prop(info: &DeviceInformation, name: &str) -> Option<u16> {
    info.Properties()
        .ok()?
        .Lookup(&HSTRING::from(name))
        .ok()?
        .cast::<IPropertyValue>()
        .ok()?
        .GetUInt16()
        .ok()
}

fn discover_endpoints(
    prev: &[Endpoint],
    nodes: &[PnpNode],
    stop: &AtomicBool,
) -> Option<Vec<Endpoint>> {
    let selectors = [
        (
            false,
            BluetoothDevice::GetDeviceSelectorFromConnectionStatus(
                BluetoothConnectionStatus::Connected,
            )
            .ok()?,
        ),
        (
            true,
            BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(
                BluetoothConnectionStatus::Connected,
            )
            .ok()?,
        ),
    ];
    let mut found = Vec::new();
    for (ble, base_selector) in selectors {
        let cat_key = if ble {
            BLUETOOTH_LE_CATEGORY
        } else {
            BLUETOOTH_MAJOR_CLASS
        };
        let props = IIterable::<HSTRING>::try_from(vec![HSTRING::from(cat_key)]).ok();
        let filter = HSTRING::from(format!(
            "({base_selector}) AND System.Devices.Aep.IsConnected:=System.StructuredQueryType.Boolean#True AND System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True"
        ));
        let infos = props
            .as_ref()
            .and_then(|p| {
                wait_async(
                    DeviceInformation::FindAllAsyncAqsFilterAndAdditionalProperties(&filter, p),
                    stop,
                )
            })
            .or_else(|| wait_async(DeviceInformation::FindAllAsyncAqsFilter(&filter), stop))?;

        let count = infos.Size().ok()?;
        for i in 0..count {
            let Ok(info) = infos.GetAt(i) else { continue };
            let Ok(id_h) = info.Id() else { continue };
            let native_id = id_h.to_string();
            let cached = prev.iter().find(|e| e.id == native_id);
            let name = info
                .Name()
                .ok()
                .map(|s| s.to_string())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| cached.map(|c| c.name.clone()));
            let Some(name): Option<String> = name else { continue };

            let (address, kind) = if let Some(old) = cached.filter(|c| c.address.is_some()) {
                let kind = if old.kind == BtDeviceKind::Other {
                    classify_device_kind(&name, !ble, None)
                } else {
                    old.kind
                };
                (old.address.clone(), kind)
            } else {
                let (addr_num, class) = if ble {
                    if let Some(dev) = wait_async(BluetoothLEDevice::FromIdAsync(&id_h), stop) {
                        let out = (
                            dev.BluetoothAddress().ok(),
                            dev.Appearance()
                                .ok()
                                .and_then(|v| v.RawValue().ok())
                                .map(u32::from),
                        );
                        let _ = dev.Close();
                        out
                    } else {
                        (None, None)
                    }
                } else if let Some(dev) = wait_async(BluetoothDevice::FromIdAsync(&id_h), stop) {
                    let out = (
                        dev.BluetoothAddress().ok(),
                        dev.ClassOfDevice().ok().and_then(|v| v.RawValue().ok()),
                    );
                    let _ = dev.Close();
                    out
                } else {
                    (None, None)
                };
                let address = addr_num
                    .and_then(|a| normalize_address(&format!("{a:012X}")))
                    .or_else(|| normalize_address(native_id.rsplit('-').next().unwrap_or_default()));
                (address, classify_device_kind(&name, !ble, class))
            };

            let container = address.as_ref().and_then(|a| {
                nodes
                    .iter()
                    .find(|n| &n.address == a && n.container.is_some())
                    .and_then(|n| n.container.clone())
            });
            let is_phone = uint16_prop(&info, cat_key) == Some(if ble { 1 } else { 2 })
                || nodes.iter().any(|n| {
                    n.phone
                        && (address.as_deref() == Some(n.address.as_str())
                            || (kind == BtDeviceKind::Other
                                && container.is_some()
                                && n.container == container))
                });
            let final_kind = if is_phone { BtDeviceKind::Phone } else { kind };
            found.push(Endpoint {
                id: native_id,
                address,
                container,
                name,
                kind: final_kind,
                ble,
            });
        }
    }
    Some(found)
}

fn read_char_bytes(service: &GattDeviceService, uuid: u128, stop: &AtomicBool) -> Option<Vec<u8>> {
    let chars = wait_async(
        service.GetCharacteristicsForUuidWithCacheModeAsync(
            GUID::from_u128(uuid),
            BluetoothCacheMode::Cached,
        ),
        stop,
    )?;
    if chars.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let ch = chars.Characteristics().ok()?.GetAt(0).ok()?;
    let result = wait_async(ch.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached), stop)?;
    if result.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let buf = result.Value().ok()?;
    let len = buf.Length().ok()? as usize;
    if !(1..=64).contains(&len) {
        return None;
    }
    let mut bytes = vec![0u8; len];
    DataReader::FromBuffer(&buf).ok()?.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

fn read_gatt_battery(target: &Target, stop: &AtomicBool) -> Option<Sample> {
    let dev = BleHandle(wait_async(
        BluetoothLEDevice::FromIdAsync(&HSTRING::from(&target.endpoint.id)),
        stop,
    )?);
    if dev.0.ConnectionStatus().ok()? != BluetoothConnectionStatus::Connected {
        return None;
    }
    let services = wait_async(
        dev.0.GetGattServicesForUuidWithCacheModeAsync(
            GUID::from_u128(BATTERY_SERVICE_UUID),
            BluetoothCacheMode::Cached,
        ),
        stop,
    )?;
    if services.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let list: Vec<_> = services.Services().ok()?.into_iter().map(GattServiceGuard).collect();
    let (percent, charging) = list
        .iter()
        .filter_map(|svc| {
            let level = read_char_bytes(&svc.0, BATTERY_LEVEL_UUID, stop).and_then(|b| match b.as_slice() {
                [v] if *v <= 100 => Some(*v),
                _ => None,
            });
            let status = read_char_bytes(&svc.0, BATTERY_STATUS_UUID, stop)
                .and_then(|b| parse_bas_status(&b));
            service_level(level, status)
        })
        .min_by_key(|(pct, _)| *pct)?;
    Some(Sample {
        key: target.key.clone(),
        session: target.session,
        percent,
        charging,
        source: ReadingSource::Gatt,
        observed: Instant::now(),
    })
}

fn pnp_samples(targets: &[Target], nodes: &[PnpNode], now: Instant) -> Vec<Sample> {
    let mut map: BTreeMap<(String, u64), u8> = BTreeMap::new();
    for t in targets {
        let Some(addr) = t.endpoint.address.as_deref() else {
            continue;
        };
        if let Some(level) = nodes
            .iter()
            .filter(|n| n.address == addr)
            .filter_map(|n| n.battery)
            .min()
        {
            let entry = map.entry((t.key.clone(), t.session)).or_insert(level);
            *entry = (*entry).min(level);
        }
    }
    map.into_iter()
        .map(|((key, session), percent)| Sample {
            key,
            session,
            percent,
            charging: None,
            source: ReadingSource::Windows,
            observed: now,
        })
        .collect()
}

pub fn spawn_bluetooth_monitor(tx: Sender<Vec<BluetoothDeviceInfo>>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("moonisle-bt".into())
        .spawn(move || {
            let Some(_apt) = Apartment::new() else {
                return;
            };
            let (gatt_tx, gatt_rx) = bounded::<Vec<Target>>(1);
            let (res_tx, res_rx) = bounded::<Sample>(64);
            let gatt_stop = stop.clone();
            let gatt_worker = std::thread::Builder::new()
                .name("moonisle-bt-gatt".into())
                .spawn(move || {
                    let Some(_apt) = Apartment::new() else {
                        return;
                    };
                    while !gatt_stop.load(Ordering::Relaxed) {
                        let Ok(mut targets) = gatt_rx.recv_timeout(Duration::from_millis(250)) else {
                            continue;
                        };
                        while let Ok(latest) = gatt_rx.try_recv() {
                            targets = latest;
                        }
                        for t in targets.iter().filter(|t| t.endpoint.ble) {
                            if gatt_stop.load(Ordering::Relaxed) {
                                return;
                            }
                            if let Some(sample) = read_gatt_battery(t, &gatt_stop) {
                                let _ = res_tx.try_send(sample);
                            }
                        }
                    }
                })
                .ok();

            let mut registry = Registry::default();
            let mut nodes = Vec::new();
            let mut last_poll: Option<Instant> = None;
            let mut last_ids: Vec<(String, u64)> = Vec::new();
            let mut last_sent: Vec<BluetoothDeviceInfo> = Vec::new();
            let mut sent_initial = false;

            while !stop.load(Ordering::Relaxed) {
                let now = Instant::now();
                let due = last_poll.is_none_or(|t| now.saturating_duration_since(t) >= POLL_INTERVAL);
                let mut fresh_nodes = if due { scan_pnp_nodes() } else { None };
                if let Some(ref f) = fresh_nodes {
                    nodes = f.clone();
                }

                if let Some(found) = discover_endpoints(&registry.endpoints, &nodes, &stop) {
                    registry.discover(found, now);
                    let targets = registry.targets();
                    let ids: Vec<(String, u64)> = targets
                        .iter()
                        .map(|t| (t.endpoint.id.clone(), t.session))
                        .collect();
                    if due || ids != last_ids {
                        last_poll = Some(now);
                        last_ids = ids;
                        if !due {
                            fresh_nodes = scan_pnp_nodes();
                        }
                        if let Some(ref f) = fresh_nodes {
                            for s in pnp_samples(&targets, f, Instant::now()) {
                                registry.ingest(s);
                            }
                            nodes = f.clone();
                        }
                        let _ = gatt_tx.try_send(targets);
                    }
                    while let Ok(s) = res_rx.try_recv() {
                        registry.ingest(s);
                    }
                    let snap = registry.snapshot(Instant::now());
                    if !sent_initial || snap != last_sent {
                        sent_initial = true;
                        last_sent = snap.clone();
                        if matches!(tx.try_send(snap), Err(TrySendError::Disconnected(_))) {
                            break;
                        }
                    }
                }

                let steps = (DISCOVER_INTERVAL.as_millis() / 100) as usize;
                for _ in 0..steps {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            stop.store(true, Ordering::Relaxed);
            drop(gatt_tx);
            if let Some(h) = gatt_worker {
                let _ = h.join();
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_headphones_earbuds_mouse_and_excludes_phones() {
        assert_eq!(classify_device_kind("AirPods Pro 2", false, None), BtDeviceKind::Earbuds);
        assert_eq!(classify_device_kind("AirPods Max", true, None), BtDeviceKind::Headphones);
        assert_eq!(classify_device_kind("WH-1000XM5", true, None), BtDeviceKind::Headphones);
        assert_eq!(classify_device_kind("WF-1000XM5", true, None), BtDeviceKind::Earbuds);
        assert_eq!(classify_device_kind("MX Master 3S Mouse", false, Some(15 << 6 | 2)), BtDeviceKind::Mouse);
        assert_eq!(classify_device_kind("Logi 鼠标", false, None), BtDeviceKind::Mouse);
        assert_eq!(classify_device_kind("Keychron K3", false, Some(15 << 6 | 1)), BtDeviceKind::Keyboard);
        assert_eq!(classify_device_kind("Xiaomi 15", false, None), BtDeviceKind::Phone);
        assert_eq!(classify_device_kind("Renamed", true, Some(2 << 8)), BtDeviceKind::Phone);
    }

    #[test]
    fn parses_bas_status_characteristic() {
        let report = [7, 0x21, 0, 0x34, 0x12, 42, 0];
        assert_eq!(
            service_level(None, parse_bas_status(&report)),
            Some((42, Some(true)))
        );
        assert_eq!(
            service_level(None, parse_bas_status(&[2, 0x41, 0, 0])),
            Some((0, Some(false)))
        );
        assert_eq!(
            service_level(Some(75), parse_bas_status(&[2, 1, 0, 255])),
            Some((75, None))
        );
        assert_eq!(
            service_level(Some(10), parse_bas_status(&[0, 0, 0])),
            None
        );
        assert!(parse_bas_status(&[7, 0x21]).is_none());
    }

    #[test]
    fn extracts_normalized_mac_from_pnp_instance_id() {
        assert_eq!(
            pnp_address(r"BTHENUM\DEV_AA11BB22CC33\7&1234&0&BLUETOOTHDEVICE"),
            Some("AA11BB22CC33".into())
        );
        assert_eq!(
            pnp_address(r"BTHLEDEVICE\{0000180F-0000-1000-8000-00805F9B34FB}_AA11BB22CC33\8&1234"),
            Some("AA11BB22CC33".into())
        );
        assert_eq!(normalize_address("aa:11:bb:22:cc:33"), Some("AA11BB22CC33".into()));
        assert_eq!(normalize_address("00:00:00:00:00:00"), None);
    }
}
