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

    // Settings / Preferences
    OpenSettings,
    ToggleOsdEnabled,
    ToggleSuppressNativeOsd,
    ToggleSuppressMdfOsd,
    RestartMyDockFinder,
    ToggleIslandShadow,
    SetIslandPlacement(String),
    SetThemeMode(String),
    ToggleWidgetsEnabled,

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
    LaunchpadPickAddFiles,
    LaunchpadSetGrid { cols: u8, rows: u8 },
    LaunchpadSetIconSize(f32),
    LaunchpadToggleHideNames,
    LaunchpadReorder { from_path: String, to_path: String },
    LaunchpadHideOrRemove(String),
    LaunchpadRestoreHidden,
    LaunchpadSyncDockOrder,
    ToggleStageWall,
    StartColorPicker,
    PowerAction(&'static str),
    SaveConfig,
}
