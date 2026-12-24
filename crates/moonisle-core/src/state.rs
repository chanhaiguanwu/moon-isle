use crate::ai_quota::AiQuotaSnapshot;
use crate::dock_metrics::ScreenRect;

#[derive(Debug, Clone, Default)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub exe_path: String,
    pub app_name: String,
    pub minimized: bool,
    pub maximized: bool,
    pub rect: Option<ScreenRect>,
    pub is_active: bool,
}

#[derive(Debug, Clone)]
pub struct DockAppEntry {
    pub uid: String,
    pub name: String,
    pub exe_path: String,
    pub icon_key: String,
    pub pinned: bool,
    pub running: bool,
    pub active: bool,
    pub windows: Vec<WindowInfo>,
    pub kind: DockEntryKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockEntryKind {
    Finder,
    Launchpad,
    App,
    Downloads,
    Trash,
    Settings,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LyricWordSpan {
    pub text: String,
    pub start_sec: f64,
    pub dur_sec: f64,
}

#[derive(Debug, Clone, Default)]
pub struct MediaState {
    pub active: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub app_name: String,
    pub source_id: String,
    pub pos_sec: f64,
    pub dur_sec: f64,
    pub audio_only: bool,
    pub lyric_cur: String,
    pub lyric_next: String,
    pub lyric_progress: f32,
    pub lyric_offset_sec: f64,
    pub lyric_line_start: f64,
    pub lyric_line_end: f64,
    pub lyric_words: Vec<LyricWordSpan>,
    pub cover_url: String,
    pub cover_luma: f32,
    pub cover_accent: [u8; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BtDeviceKind {
    Headphones,
    Earbuds,
    Mouse,
    Keyboard,
    Gamepad,
    Speaker,
    Watch,
    Phone,
    #[default]
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BluetoothDeviceInfo {
    pub id: String,
    pub name: String,
    pub kind: BtDeviceKind,
    pub battery: Option<u8>,
    pub charging: Option<bool>,
    pub connected: bool,
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WeatherDayForecast {
    pub label: String,
    pub date: String,
    pub wmo_code: u8,
    pub high_c: f32,
    pub low_c: f32,
    pub rain_pct: u8,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WeatherSnapshot {
    pub loaded: bool,
    pub city: String,
    pub temp_c: f32,
    pub feels_like_c: f32,
    pub humidity: u8,
    pub wind_kmh: f32,
    pub wmo_code: u8,
    pub is_day: bool,
    pub condition: String,
    pub high_c: f32,
    pub low_c: f32,
    pub daily: Vec<WeatherDayForecast>,
    pub updated_at_sec: i64,
    pub error: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputOsdKind {
    CapsLock,
    NumLock,
    ImeSwitch,
}

#[derive(Debug, Clone, Default)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AudioAppSession {
    pub key: String,
    pub pid: u32,
    pub name: String,
    pub volume: u8,
    pub muted: bool,
    pub peak: f32,
}

#[derive(Debug, Clone, Default)]
pub struct AudioState {
    pub volume: u8,
    pub muted: bool,
    pub device_name: String,
    pub default_id: String,
    pub devices: Vec<AudioDeviceInfo>,
    pub sessions: Vec<AudioAppSession>,
}

#[derive(Debug, Clone, Default)]
pub struct SystemStats {
    pub cpu_pct: u8,
    pub ram_pct: u8,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub battery_pct: u8,
    pub battery_charging: bool,
    pub has_battery: bool,
    pub net_rx_bps: u64,
    pub net_tx_bps: u64,
    pub brightness: i32, // -1 if unavailable
    pub recycle_count: u64,
    pub process_mem_mb: f32,
}

#[derive(Debug, Clone, Default)]
pub struct TrayAppItem {
    pub id: String,
    pub hwnd: isize,
    pub uid: u32,
    pub callback_msg: u32,
    pub u_version: u32,
    pub pid: u32,
    pub h_icon: isize,
    pub title: String,
    pub status: String,
    pub tooltip: String,
    pub exe_path: String,
    pub icon_key: String,
    pub is_system: bool,
    pub uia_class: String,
    pub uia_ordinal: u32,
    pub uia_rect: [i32; 4],
}

#[derive(Debug, Clone, Default)]
pub struct NotificationItem {
    pub id: i64,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_sec: i64,
    pub launch: String,
    pub handler_id: String,
}

#[derive(Debug, Clone)]
pub struct AppCatalogItem {
    pub name: String,
    pub path: String,
    pub icon_key: String,
}

#[derive(Debug, Clone, Default)]
pub struct WallpaperItem {
    pub id: String,
    pub name: String,
    pub path: String,
    pub thumb_key: String,
    pub accent_top: [u8; 3],
    pub accent_mid: [u8; 3],
    pub accent_bot: [u8; 3],
}

#[derive(Debug, Clone, Default)]
pub struct IslandRuntimeState {
    pub media: MediaState,
    pub timer_running: bool,
    pub timer_remaining_sec: u32,
    pub timer_total_sec: u32,
    pub notif_unread: usize,
    pub dnd: bool,
    pub keep_awake: bool,
    pub night_shift: bool,
    pub desktop_icons_visible: bool,
    pub dark_mode: bool,
    pub cam_in_use: bool,
    pub mic_in_use: bool,
    pub net_rx_bps: u64,
    pub shelf_files: Vec<String>,
    pub note: String,
    pub ai_compact_text: String,
    pub ai_has_data: bool,
    pub ai_is_low: bool,
    pub bluetooth_devices: Vec<BluetoothDeviceInfo>,
    pub weather: WeatherSnapshot,
}

#[derive(Debug, Clone, Default)]
pub struct ProxyStatus {
    pub active: bool,
    pub controllable: bool,
    pub controller_url: String,
    pub secret: String,
    pub mode: String,       // rule | global | direct
    pub mode_label: String, // 规则 | 全局 | 直连
    pub node_name: String,
    pub delay_ms: Option<u32>,
    pub server: String,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateStatus {
    pub checking: bool,
    pub downloading: bool,
    pub has_update: bool,
    pub current_version: String,
    pub latest_version: String,
    pub release_notes: String,
    pub release_url: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub downloaded_path: String,
    pub checked_at: String,
    pub status_text: String,
    pub error: String,
}

#[derive(Debug, Clone, Default)]
pub struct AppSnapshot {
    pub active_hwnd: isize,
    pub active_app_name: String,
    pub active_window_title: String,
    pub fullscreen_active: bool,
    pub primary_has_maximized: bool,
    pub dock_overlapped: bool,
    pub windows: Vec<WindowInfo>,
    pub audio: AudioState,
    pub media: MediaState,
    pub stats: SystemStats,
    pub notifications: Vec<NotificationItem>,
    pub tray_items: Vec<TrayAppItem>,
    pub ai_quota: AiQuotaSnapshot,
    pub proxy: ProxyStatus,
    pub update: UpdateStatus,
    pub recent_logs: Vec<String>,
    pub log_file_path: String,
    pub log_file_size_kb: u64,
    pub catalog: Vec<AppCatalogItem>,
    pub wallpapers: Vec<WallpaperItem>,
    pub current_wallpaper: String,
    pub downloads: Vec<String>,
    pub dark_mode_os: bool,
    pub desktop_icons_visible: bool,
    pub keep_awake: bool,
    pub night_shift: bool,
    pub cam_in_use: bool,
    pub mic_in_use: bool,
    pub bluetooth_devices: Vec<BluetoothDeviceInfo>,
    pub weather: WeatherSnapshot,
}
