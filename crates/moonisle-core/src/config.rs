use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MacDeskConfig {
    pub version: u32,
    pub first_run: bool,
    pub theme: String,       // auto | light | dark
    pub brand_style: String, // clean | classic
    pub launch_at_login: bool,
    pub dock: DockConfig,
    pub menubar: MenuBarConfig,
    pub taskbar: TaskbarConfig,
    pub tray: TrayConfig,
    pub launchpad: LaunchpadConfig,
    pub stage_wall: StageWallConfig,
    pub calendar: CalendarConfig,
    pub osd: OsdConfig,
    pub notifications: NotificationsConfig,
    pub ai_quota: AiQuotaConfig,
    pub bluetooth: BluetoothConfig,
    pub weather: WeatherConfig,
    pub agent_cli: AgentCliConfig,
    pub island: IslandConfig,
    pub window_snap: WindowSnapConfig,
    pub night_shift: NightShiftConfig,
    pub live_wallpaper: LiveWallpaperConfig,
    pub widgets: WidgetsConfig,
    pub hot_corners: HotCornersConfig,
    pub keys: KeysConfig,
    pub logging: LoggingConfig,
    pub updates: UpdatesConfig,
    pub pins: Vec<DockPin>,
    pub original: Option<OriginalSystemSnapshot>,
}

impl Default for MacDeskConfig {
    fn default() -> Self {
        Self {
            version: 2,
            first_run: true,
            theme: "auto".into(),
            brand_style: "clean".into(),
            launch_at_login: false,
            dock: DockConfig::default(),
            menubar: MenuBarConfig::default(),
            taskbar: TaskbarConfig::default(),
            tray: TrayConfig::default(),
            launchpad: LaunchpadConfig::default(),
            stage_wall: StageWallConfig::default(),
            calendar: CalendarConfig::default(),
            osd: OsdConfig::default(),
            notifications: NotificationsConfig::default(),
            ai_quota: AiQuotaConfig::default(),
            bluetooth: BluetoothConfig::default(),
            weather: WeatherConfig::default(),
            agent_cli: AgentCliConfig::default(),
            island: IslandConfig::default(),
            window_snap: WindowSnapConfig::default(),
            night_shift: NightShiftConfig::default(),
            live_wallpaper: LiveWallpaperConfig::default(),
            widgets: WidgetsConfig::default(),
            hot_corners: HotCornersConfig::default(),
            keys: KeysConfig::default(),
            logging: LoggingConfig::default(),
            updates: UpdatesConfig::default(),
            pins: Vec::new(),
            original: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct DockPin {
    pub id: String,
    pub name: String,
    pub path: String,
    pub args: String,
    pub custom_icon: String,
}

impl Default for DockPin {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            path: String::new(),
            args: String::new(),
            custom_icon: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OriginalSystemSnapshot {
    pub taskbar_auto_hide: bool,
    pub taskbar_visible: bool,
    pub dark_mode: bool,
    pub desktop_icons_visible: bool,
    pub wallpaper_path: String,
}

impl Default for OriginalSystemSnapshot {
    fn default() -> Self {
        Self {
            taskbar_auto_hide: false,
            taskbar_visible: true,
            dark_mode: false,
            desktop_icons_visible: true,
            wallpaper_path: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct DockConfig {
    pub enabled: bool,
    pub icon_size: f32,
    pub magnify: bool,
    pub magnify_size: f32,
    pub hover_style: String, // wave | lift | pop | none
    pub magnify_range: f32,
    pub magnify_speed: f32,
    pub icon_gap: f32,
    pub bottom_offset: f32,
    pub bounce: bool,
    pub show_preview: bool,
    pub show_tooltip: bool,
    pub opacity: u8,
    pub hide_mode: String, // never | dodge | always
    pub auto_hide: bool,
    pub reserve: bool,
    pub adaptive_backdrop: bool,
    pub show_running: bool,
    pub plate: bool,
    pub show_downloads: bool,
    pub show_settings: bool,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            icon_size: 50.0,
            magnify: true,
            magnify_size: 84.0,
            hover_style: "wave".into(),
            magnify_range: 1.95,
            magnify_speed: 18.0,
            icon_gap: 8.0,
            bottom_offset: 6.0,
            bounce: true,
            show_preview: true,
            show_tooltip: true,
            opacity: 76,
            hide_mode: "never".into(),
            auto_hide: false,
            reserve: true,
            adaptive_backdrop: true,
            show_running: true,
            plate: false,
            show_downloads: true,
            show_settings: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MenuBarConfig {
    pub enabled: bool,
    pub logo_style: String, // macdesk | sparkle | command | classic
    pub blur: bool,
    pub reserve: bool,
    pub adaptive_backdrop: bool,
    pub show_date: bool,
    pub show_week: bool,
    pub show_seconds: bool,
    pub hour24: bool,
    pub show_battery: bool,
    pub show_stats: bool,
    pub show_net_speed: bool,
    pub collapsed: bool,
}

impl Default for MenuBarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            logo_style: "macdesk".into(),
            blur: true,
            reserve: true,
            adaptive_backdrop: true,
            show_date: true,
            show_week: true,
            show_seconds: false,
            hour24: true,
            show_battery: true,
            show_stats: true,
            show_net_speed: true,
            collapsed: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskbarConfig {
    pub mode: String, // normal | hidden | autohide
}

impl Default for TaskbarConfig {
    fn default() -> Self {
        Self {
            mode: "normal".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TrayConfig {
    pub view_mode: String, // list | grid
}

impl Default for TrayConfig {
    fn default() -> Self {
        Self {
            view_mode: "list".into(),
        }
    }
}

fn default_lp_columns() -> u8 {
    7
}

fn default_lp_rows() -> u8 {
    5
}

fn default_lp_icon_size() -> f32 {
    50.0
}

fn default_lp_source_mode() -> String {
    "desktop".into()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LaunchpadConfig {
    pub hotkey: String,
    pub hide_app_names: bool,
    #[serde(default)]
    pub pinned: Vec<String>,
    #[serde(default)]
    pub recent: Vec<String>,
    #[serde(default = "default_lp_columns")]
    pub columns: u8,
    #[serde(default = "default_lp_rows")]
    pub rows: u8,
    #[serde(default = "default_lp_icon_size")]
    pub icon_size: f32,
    #[serde(default)]
    pub custom_order: Vec<String>,
    #[serde(default)]
    pub hidden: Vec<String>,
    #[serde(default = "default_true")]
    pub sync_mydockfinder: bool,
    #[serde(default = "default_lp_source_mode")]
    pub source_mode: String, // desktop | all | custom
}

impl Default for LaunchpadConfig {
    fn default() -> Self {
        Self {
            // Swapped with StageWall from the legacy defaults; configurable later.
            hotkey: "Alt+Space".into(),
            hide_app_names: false,
            pinned: Vec::new(),
            recent: Vec::new(),
            columns: default_lp_columns(),
            rows: default_lp_rows(),
            icon_size: default_lp_icon_size(),
            custom_order: Vec::new(),
            hidden: Vec::new(),
            sync_mydockfinder: true,
            source_mode: default_lp_source_mode(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StageWallConfig {
    pub enabled: bool,
    pub hotkey: String,
    pub default_mode: String, // spatial | focus | strip
    pub columns: u32,
    pub show_in_menu_bar: bool,
    pub show_proxy_in_menu_bar: bool,
    pub proxy_controller_url: String,
    pub proxy_secret: String,
}

impl Default for StageWallConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            // Swapped with Launchpad from the legacy defaults; configurable later.
            hotkey: "Alt+F1".into(),
            default_mode: "spatial".into(),
            columns: 4,
            show_in_menu_bar: true,
            show_proxy_in_menu_bar: true,
            proxy_controller_url: String::new(),
            proxy_secret: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CalendarConfig {
    pub show_lunar: bool,
}

impl Default for CalendarConfig {
    fn default() -> Self {
        Self { show_lunar: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OsdConfig {
    pub enabled: bool,
    pub replace_native: bool,
    #[serde(default = "default_true")]
    pub suppress_mydockfinder_osd: bool,
    #[serde(default)]
    pub mydockfinder_prev_mediatype: Option<String>,
    pub volume_step: u8,
    pub sound_feedback: bool,
    #[serde(default = "default_true")]
    pub input_status_enabled: bool,
}

impl Default for OsdConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            replace_native: true,
            suppress_mydockfinder_osd: true,
            mydockfinder_prev_mediatype: None,
            volume_step: 2,
            sound_feedback: false,
            input_status_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct BluetoothConfig {
    pub enabled: bool,
    pub resident_enabled: bool,
    pub max_resident: u8,
    pub pinned_ids: Vec<String>,
    pub low_battery_alert: bool,
}

impl Default for BluetoothConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            resident_enabled: true,
            max_resident: 2,
            pinned_ids: Vec::new(),
            low_battery_alert: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WeatherConfig {
    pub enabled: bool,
    pub resident_enabled: bool,
    pub city: String,
}

impl Default for WeatherConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            resident_enabled: true,
            city: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentCliItem {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: String,
    pub workdir: String,
    pub enabled: bool,
    pub detected: bool,
    pub accent: String,
}

impl Default for AgentCliItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            command: String::new(),
            args: String::new(),
            workdir: String::new(),
            enabled: true,
            detected: false,
            accent: "#30D158".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentCliConfig {
    pub enabled: bool,
    pub terminal: String, // auto | wt | pwsh | cmd
    pub default_workdir: String,
    pub default_id: String,
    pub keep_open: bool,
    pub items: Vec<AgentCliItem>,
}

impl Default for AgentCliConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            terminal: "auto".into(),
            default_workdir: String::new(),
            default_id: String::new(),
            keep_open: false,
            items: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NotificationsConfig {
    pub enabled: bool,
    pub dnd: bool,
    pub island_alert: bool,
    pub suppress_native_toast: bool,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            dnd: false,
            island_alert: true,
            suppress_native_toast: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AiRelayConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub enabled: bool,
}

impl Default for AiRelayConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            base_url: String::new(),
            api_key: String::new(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AiQuotaConfig {
    pub enabled: bool,
    pub show_in_menu_bar: bool,
    pub show_used_pct: bool,
    pub source: String, // auto | claude-code | codex
    pub status_file: String,
    pub codex_root: String,
    pub daily_budget_usd: f64,
    pub low_alert: bool,
    pub low_threshold: u8,
    pub refresh_sec: u32,
    pub relays: Vec<AiRelayConfig>,
}

impl Default for AiQuotaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show_in_menu_bar: true,
            show_used_pct: true,
            source: "auto".into(),
            status_file: String::new(),
            codex_root: String::new(),
            daily_budget_usd: 0.0,
            low_alert: true,
            low_threshold: 20,
            refresh_sec: 60,
            relays: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct IslandModuleToggle {
    pub enabled: bool,
    pub display: String, // compact | expanded
}

impl Default for IslandModuleToggle {
    fn default() -> Self {
        Self {
            enabled: true,
            display: "compact".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct IslandModulesConfig {
    pub media: IslandModuleToggle,
    pub timer: IslandModuleToggle,
    pub weather: IslandModuleToggle,
    pub bluetooth: IslandModuleToggle,
    pub agent: IslandModuleToggle,
    pub notif: IslandModuleToggle,
    pub shelf: IslandModuleToggle,
    pub note: IslandModuleToggle,
    pub ai_quota: IslandModuleToggle,
    pub quick: IslandModuleToggle,
}

impl Default for IslandModulesConfig {
    fn default() -> Self {
        Self {
            media: IslandModuleToggle {
                enabled: true,
                display: "compact".into(),
            },
            timer: IslandModuleToggle {
                enabled: true,
                display: "compact".into(),
            },
            weather: IslandModuleToggle {
                enabled: true,
                display: "compact".into(),
            },
            bluetooth: IslandModuleToggle {
                enabled: true,
                display: "compact".into(),
            },
            agent: IslandModuleToggle {
                enabled: true,
                display: "expanded".into(),
            },
            notif: IslandModuleToggle {
                enabled: true,
                display: "compact".into(),
            },
            shelf: IslandModuleToggle {
                enabled: true,
                display: "expanded".into(),
            },
            note: IslandModuleToggle {
                enabled: true,
                display: "expanded".into(),
            },
            ai_quota: IslandModuleToggle {
                enabled: false,
                display: "compact".into(),
            },
            quick: IslandModuleToggle {
                enabled: true,
                display: "expanded".into(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportantDotConfig {
    pub enabled: bool,
    pub apps: Vec<String>,
}

impl Default for ImportantDotConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            apps: vec!["微信".into(), "QQ".into()],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct QuickActionsConfig {
    pub order: Vec<String>,
    pub hidden: Vec<String>,
}

impl Default for QuickActionsConfig {
    fn default() -> Self {
        Self {
            order: vec![
                "screenSwitch".into(),
                "pad".into(),
                "color".into(),
                "awake".into(),
                "ns".into(),
                "dnd".into(),
                "desk".into(),
                "theme".into(),
                "lock".into(),
            ],
            hidden: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct IslandConfig {
    pub enabled: bool,
    pub placement: String, // split | below | notch
    pub media_compact_width_percent: f32,
    pub takeover_osd: bool,
    #[serde(default)]
    pub show_shadow: bool,
    #[serde(default = "default_true")]
    pub minimize_to_island: bool,
    pub collapse_when_all_off: bool,
    pub notif_badge: bool,
    #[serde(default = "default_true")]
    pub resident_hover_reveal: bool,
    pub note: String,
    pub order: Vec<String>,
    pub modules: IslandModulesConfig,
    pub important_dot: ImportantDotConfig,
    pub quick_actions: QuickActionsConfig,
}

impl Default for IslandConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            placement: "split".into(),
            media_compact_width_percent: 10.0,
            takeover_osd: true,
            show_shadow: false,
            minimize_to_island: true,
            collapse_when_all_off: true,
            notif_badge: true,
            resident_hover_reveal: true,
            note: String::new(),
            order: vec![
                "media".into(),
                "timer".into(),
                "weather".into(),
                "bt".into(),
                "agent".into(),
                "notif".into(),
                "shelf".into(),
                "note".into(),
                "aiQuota".into(),
                "quick".into(),
            ],
            modules: IslandModulesConfig::default(),
            important_dot: ImportantDotConfig::default(),
            quick_actions: QuickActionsConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowSnapConfig {
    pub enabled: bool,
}

impl Default for WindowSnapConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NightShiftConfig {
    pub enabled: bool,
    pub warmth: u8,
    pub auto_schedule: bool,
}

impl Default for NightShiftConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            warmth: 45,
            auto_schedule: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LiveWallpaperConfig {
    pub enabled: bool,
    pub active_id: String,
    pub active_file: String,
    pub fit: String,          // cover | contain | fill
    pub display_mode: String, // primary | all | span
    pub muted: bool,
    pub volume: u8,
    pub speed_pct: u16,
    pub pause_on_fullscreen: bool,
    pub pause_on_maximized: bool,
    pub pause_on_battery: bool,
}

impl Default for LiveWallpaperConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            active_id: String::new(),
            active_file: String::new(),
            fit: "cover".into(),
            display_mode: "primary".into(),
            muted: true,
            volume: 0,
            speed_pct: 100,
            pause_on_fullscreen: true,
            pause_on_maximized: true,
            pause_on_battery: true,
        }
    }
}

fn default_widget_glass_style() -> String {
    "clear".into()
}

fn default_widget_opacity() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WidgetItemConfig {
    pub id: String,
    pub kind: String,     // clock | analog_clock | calendar | stats | media | ai_quota | countdown | todo | note | weather
    pub size: String,     // small (1x1) | wide (2x1) | large (2x2)
    pub title: String,    // custom title (e.g. countdown name / note title / city)
    pub subtitle: String, // custom date YYYY-MM-DD / note text / todo items joined by '\n'
    pub checked_mask: u32,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(default)]
    pub glass_style: Option<String>, // clear | tinted | frosted (None = inherit global)
    #[serde(default)]
    pub opacity: Option<f32>,        // 0.5..=1.2 (None = inherit global)
    #[serde(default)]
    pub accent: Option<String>,      // blue | purple | orange | green | pink | mono
    #[serde(default)]
    pub locked: bool,
}

impl Default for WidgetItemConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: "clock".into(),
            size: "small".into(),
            title: String::new(),
            subtitle: String::new(),
            checked_mask: 0,
            x: None,
            y: None,
            glass_style: None,
            opacity: None,
            accent: None,
            locked: false,
        }
    }
}

pub fn default_widget_items() -> Vec<WidgetItemConfig> {
    vec![
        WidgetItemConfig {
            id: "w-clock".into(),
            kind: "clock".into(),
            size: "small".into(),
            title: "时钟".into(),
            ..Default::default()
        },
        WidgetItemConfig {
            id: "w-calendar".into(),
            kind: "calendar".into(),
            size: "small".into(),
            title: "农历日历".into(),
            ..Default::default()
        },
        WidgetItemConfig {
            id: "w-stats".into(),
            kind: "stats".into(),
            size: "wide".into(),
            title: "系统性能".into(),
            ..Default::default()
        },
        WidgetItemConfig {
            id: "w-media".into(),
            kind: "media".into(),
            size: "wide".into(),
            title: "正在播放".into(),
            ..Default::default()
        },
        WidgetItemConfig {
            id: "w-ai".into(),
            kind: "ai_quota".into(),
            size: "wide".into(),
            title: "AI 额度监控".into(),
            ..Default::default()
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WidgetsConfig {
    pub enabled: bool,
    pub items: Vec<WidgetItemConfig>,
    pub clock: bool,
    pub calendar: bool,
    pub stats: bool,
    pub media: bool,
    pub ai_quota: bool,
    pub note: bool,
    pub note_text: String,
    pub weather_city: String,
    pub x: Option<i32>,
    pub y: Option<i32>,
    #[serde(default = "default_widget_glass_style")]
    pub glass_style: String, // clear | tinted | frosted
    #[serde(default = "default_widget_opacity")]
    pub opacity: f32,
    #[serde(default = "default_true")]
    pub snap_to_grid: bool,
}

impl Default for WidgetsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            items: default_widget_items(),
            clock: true,
            calendar: true,
            stats: true,
            media: true,
            ai_quota: true,
            note: true,
            note_text: "MacDesk Native Rust 180Hz".into(),
            weather_city: "北京".into(),
            x: None,
            y: None,
            glass_style: default_widget_glass_style(),
            opacity: default_widget_opacity(),
            snap_to_grid: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct HotCornersConfig {
    pub enabled: bool,
    pub top_left: String,
    pub top_right: String,
    pub bottom_left: String,
    pub bottom_right: String,
}

impl Default for HotCornersConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            top_left: "none".into(),
            top_right: "none".into(),
            bottom_left: "launchpad".into(),
            bottom_right: "desktop".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct KeysConfig {
    pub win_key_action: String, // none | powermenu | launchpad
    pub intercept_win_a: bool,
}

impl Default for KeysConfig {
    fn default() -> Self {
        Self {
            win_key_action: "powermenu".into(),
            intercept_win_a: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LoggingConfig {
    pub debug: bool,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self { debug: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdatesConfig {
    pub auto_check: bool,
    pub skipped_version: String,
    pub mirror: String,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            auto_check: true,
            skipped_version: String::new(),
            mirror: String::new(),
        }
    }
}

pub struct ConfigStore {
    dir: PathBuf,
    file: PathBuf,
    orig_file: PathBuf,
    pub data: MacDeskConfig,
}

impl ConfigStore {
    pub fn default_data_dir() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("MacDesk-RS")
    }

    pub fn load_from(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir).with_context(|| format!("create config dir {}", dir.display()))?;
        let file = dir.join("config.json");
        let orig_file = dir.join("original.json");

        let mut data = Self::read_config_with_fallback(&file);
        if orig_file.exists() {
            if let Ok(raw) = fs::read_to_string(&orig_file) {
                if let Ok(orig) = serde_json::from_str::<OriginalSystemSnapshot>(&raw) {
                    data.original = Some(orig);
                }
            }
        } else if let Some(orig) = &data.original {
            let _ = Self::write_original_once(&orig_file, orig);
        }

        // Migrate empty widget items list from older configs
        if data.widgets.items.is_empty() && data.widgets.enabled {
            data.widgets.items = default_widget_items();
        }
        // Migrate island tab order so existing configs gain weather / bt / agent tabs
        for required in ["weather", "bt", "agent"] {
            if !data.island.order.iter().any(|id| id == required) {
                if let Some(pos) = data.island.order.iter().position(|id| id == "notif") {
                    data.island.order.insert(pos, required.into());
                } else {
                    data.island.order.push(required.into());
                }
            }
        }

        // Normalize dock hideMode / autoHide coherence
        match data.dock.hide_mode.as_str() {
            "always" => data.dock.auto_hide = true,
            "dodge" | "never" => data.dock.auto_hide = false,
            _ => {
                data.dock.hide_mode = if data.dock.auto_hide {
                    "always".into()
                } else {
                    "never".into()
                };
            }
        }

        Ok(Self {
            dir,
            file,
            orig_file,
            data,
        })
    }

    fn read_config_with_fallback(file: &Path) -> MacDeskConfig {
        if let Ok(raw) = fs::read_to_string(file) {
            if let Ok(parsed) = serde_json::from_str::<MacDeskConfig>(&raw) {
                return parsed;
            }
            let backup_corrupt = file.with_extension(format!(
                "json.corrupt-{}",
                chrono::Utc::now().timestamp_millis()
            ));
            let _ = fs::copy(file, backup_corrupt);
        }
        let bak = file.with_extension("json.bak");
        if let Ok(raw) = fs::read_to_string(&bak) {
            if let Ok(parsed) = serde_json::from_str::<MacDeskConfig>(&raw) {
                return parsed;
            }
        }
        MacDeskConfig::default()
    }

    pub fn save(&self) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        let json = serde_json::to_string_pretty(&self.data)?;
        let tmp = self.file.with_extension("json.tmp");
        fs::write(&tmp, &json)?;
        if self.file.exists() {
            let _ = fs::copy(&self.file, self.file.with_extension("json.bak"));
        }
        if fs::rename(&tmp, &self.file).is_err() {
            fs::write(&self.file, &json)?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    }

    pub fn save_original_once(&mut self, orig: OriginalSystemSnapshot) -> Result<()> {
        if self.data.original.is_none() {
            self.data.original = Some(orig.clone());
        }
        Self::write_original_once(&self.orig_file, &orig)
    }

    fn write_original_once(orig_file: &Path, orig: &OriginalSystemSnapshot) -> Result<()> {
        if orig_file.exists() {
            return Ok(());
        }
        if let Some(parent) = orig_file.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(orig)?;
        let tmp = orig_file.with_extension("json.tmp");
        fs::write(&tmp, &json)?;
        if fs::rename(&tmp, orig_file).is_err() {
            fs::write(orig_file, &json)?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    }

    pub fn data_dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_save_and_corrupt_recovery() {
        let dir = std::env::temp_dir().join(format!(
            "macdesk-rs-cfg-test-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let mut store = ConfigStore::load_from(&dir).unwrap();
        store.data.dock.icon_size = 62.0;
        store.data.theme = "dark".into();
        store.save().unwrap();

        // Save second time so .bak exists with icon_size=62
        store.data.dock.icon_size = 64.0;
        store.save().unwrap();

        // Corrupt main config.json
        fs::write(dir.join("config.json"), "{broken json").unwrap();
        let recovered = ConfigStore::load_from(&dir).unwrap();
        assert_eq!(recovered.data.dock.icon_size, 62.0);
        assert_eq!(recovered.data.theme, "dark");

        // Write-once original snapshot
        let mut s2 = recovered;
        s2.save_original_once(OriginalSystemSnapshot {
            taskbar_auto_hide: false,
            taskbar_visible: true,
            dark_mode: false,
            desktop_icons_visible: true,
            wallpaper_path: "C:\\wall.jpg".into(),
        })
        .unwrap();
        s2.save_original_once(OriginalSystemSnapshot {
            taskbar_auto_hide: true,
            taskbar_visible: false,
            dark_mode: true,
            desktop_icons_visible: false,
            wallpaper_path: "C:\\other.jpg".into(),
        })
        .unwrap();
        let reloaded = ConfigStore::load_from(&dir).unwrap();
        assert_eq!(
            reloaded.data.original.unwrap().wallpaper_path,
            "C:\\wall.jpg"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
