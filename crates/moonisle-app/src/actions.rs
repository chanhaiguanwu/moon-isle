/// Actions emitted by MoonIsle's Dynamic Island, Desktop Widgets, and Widget Gallery.
#[derive(Debug, Clone)]
pub enum AppAction {
    // Dynamic Island
    IslandTimerToggle,
    IslandTimerReset(u32),
    IslandTimerCancel,
    IslandShelfAdd(Vec<String>),
    IslandShelfRemove(usize),
    IslandShelfClear,
    IslandShelfDragOut(String),
    IslandLanAccept(u64),
    IslandLanReject(u64),
    IslandLanSendMenu(String),
    IslandLanSendClose,
    IslandLanSend { path: String, addr: std::net::SocketAddr },
    IslandOpenFolder(String),
    IslandLanDismiss,

    // Media & Audio
    MediaControl(&'static str),
    LyricOffsetNudge(f64),
    ToggleMasterMute,

    // Notifications
    NotifSelect(i64),
    NotifCloseDetail,
    NotifOpen(i64),
    NotifDismiss(i64),
    NotifClearAll,

    // Desktop Widgets
    OpenWidgetGallery,
    WidgetAdd {
        kind: String,
        size: String,
        title: String,
        subtitle: String,
    },
    WidgetRemove(String),
    WidgetMove {
        id: String,
        delta: i32,
    },
    WidgetToggleSize(String),
    WidgetToggleTodo {
        id: String,
        bit: u32,
    },

    // Quick toggles
    ToggleDarkMode,
    ToggleNightShift,
    ToggleKeepAwake,
    ToggleDnd,
    ToggleDesktopIcons,
    ToggleLaunchpad,
    LaunchpadTogglePin(String),
    LaunchpadLaunch(String),
    LaunchpadAddFiles(Vec<String>),
    ToggleStageWall,
    StartColorPicker,
    PowerAction(&'static str),
    SaveConfig,
}
