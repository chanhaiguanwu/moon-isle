use crossbeam_channel::{unbounded, Receiver, Sender};
use moonisle_core::ai_quota::collect_local_ai_quota;
use moonisle_core::config::MacDeskConfig;
use moonisle_core::state::{
    AppSnapshot, BluetoothDeviceInfo, InputOsdKind, MediaState, WeatherSnapshot,
};
use moonisle_win32::audio;
use moonisle_win32::bluetooth;
use moonisle_win32::brightness;
use moonisle_win32::icons::IconBitmap;
use moonisle_win32::input_state;
use moonisle_win32::media;
use moonisle_win32::net_stats::{check_privacy_in_use, StatsSampler};
use moonisle_win32::notifications::read_windows_notifications;
use moonisle_win32::osd_suppress::suppress_win10_native_osd;
use moonisle_win32::util::is_os_dark_mode;
use moonisle_win32::weather;
use moonisle_win32::windows::{get_desktop_icons_visible, is_fullscreen_active};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Debug, Default, Serialize, Deserialize)]
struct DismissedNotifs {
    cleared_before_id: i64,
    dismissed_ids: HashSet<i64>,
}

impl DismissedNotifs {
    fn store_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("MoonIsle")
            .join("dismissed-notifs.json")
    }

    fn load() -> Self {
        std::fs::read_to_string(Self::store_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        let p = Self::store_path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string(self) {
            let _ = std::fs::write(p, json);
        }
    }

    fn is_visible(&self, id: i64) -> bool {
        id > self.cleared_before_id && !self.dismissed_ids.contains(&id)
    }
}

#[derive(Debug, Clone)]
pub enum WorkerCommand {
    ToggleMute,
    MediaCmd(&'static str),
    NudgeLyricOffset(f64),
    ResetLyricOffset,
    SuppressOsd(bool),
    DismissNotif(i64),
    ClearAllNotifs(i64),
    RefreshWeather(String),
    UpdateConfig(Box<MacDeskConfig>),
}

#[derive(Debug, Clone)]
pub enum WorkerEvent {
    Snapshot(Box<AppSnapshot>),
    MediaUpdate(MediaState),
    BluetoothUpdate(Vec<BluetoothDeviceInfo>),
    WeatherUpdate(WeatherSnapshot),
    InputStatusOsd {
        kind: InputOsdKind,
        active: bool,
        label: String,
        badge: String,
    },
    CoverReady {
        url: String,
        sharp: Arc<IconBitmap>,
        blur: Arc<IconBitmap>,
        luma: f32,
        accent: [u8; 3],
    },
    VolumeOsd {
        volume: u8,
        muted: bool,
    },
    BrightnessOsd {
        brightness: u8,
    },
}

pub struct BackgroundRuntime {
    pub cmd_tx: Sender<WorkerCommand>,
    pub event_rx: Receiver<WorkerEvent>,
    stop: Arc<AtomicBool>,
}

impl BackgroundRuntime {
    pub fn start(wake_hwnd: isize, wake_msg: u32, initial_cfg: MacDeskConfig) -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<WorkerCommand>();
        let (event_tx, event_rx) = unbounded::<WorkerEvent>();
        let stop = Arc::new(AtomicBool::new(false));
        let media_audio_only = Arc::new(AtomicBool::new(false));
        let lyric_offset_ms = Arc::new(AtomicI32::new(0));
        let dismissed_notifs = Arc::new(Mutex::new(DismissedNotifs::load()));
        let cfg_shared = Arc::new(Mutex::new(initial_cfg));
        let (weather_tx, weather_rx) = unbounded::<String>();

        let notify_ui = move || unsafe {
            if wake_hwnd != 0 {
                let _ = PostMessageW(
                    Some(HWND(wake_hwnd as *mut _)),
                    wake_msg,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        };

        // Thread 0: Real-time CoreAudio Volume Callback (<1ms instant OSD)
        {
            let (vtx, vrx) = unbounded::<(u8, bool)>();
            audio::spawn_volume_callback_thread(vtx, stop.clone());
            let ev_tx_v = event_tx.clone();
            let stop_v = stop.clone();
            let notify_v = notify_ui;
            std::thread::Builder::new()
                .name("moonisle-vol".into())
                .spawn(move || {
                    while !stop_v.load(Ordering::Relaxed) {
                        match vrx.recv_timeout(Duration::from_millis(250)) {
                            Ok((vol, muted)) => {
                                let _ = ev_tx_v.send(WorkerEvent::VolumeOsd { volume: vol, muted });
                                notify_v();
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                })
                .ok();
        }

        let shared_brightness = Arc::new(AtomicI32::new(brightness::query_system_brightness()));

        // Thread 0b: Real-time Display Brightness Monitor (built-in LCD IOCTL ~55ms / DDC fallback)
        {
            let (btx, brx) = unbounded::<u8>();
            brightness::spawn_brightness_monitor_thread(
                btx,
                shared_brightness.clone(),
                stop.clone(),
            );
            let ev_tx_b = event_tx.clone();
            let stop_b = stop.clone();
            let notify_b = notify_ui;
            std::thread::Builder::new()
                .name("moonisle-bright-ev".into())
                .spawn(move || {
                    while !stop_b.load(Ordering::Relaxed) {
                        match brx.recv_timeout(Duration::from_millis(250)) {
                            Ok(level) => {
                                let _ = ev_tx_b.send(WorkerEvent::BrightnessOsd { brightness: level });
                                notify_b();
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                })
                .ok();
        }

        // Thread 1: Fast Command Executor
        {
            let stop_c = stop.clone();
            let ev_tx_c = event_tx.clone();
            let notify_c = notify_ui;
            let media_audio_only_c = media_audio_only.clone();
            let lyric_offset_c = lyric_offset_ms.clone();
            let dismissed_c = dismissed_notifs.clone();
            let cfg_c = cfg_shared.clone();
            let weather_tx_c = weather_tx.clone();
            std::thread::Builder::new()
                .name("moonisle-cmd".into())
                .spawn(move || {
                    while !stop_c.load(Ordering::Relaxed) {
                        match cmd_rx.recv_timeout(Duration::from_millis(150)) {
                            Ok(cmd) => match cmd {
                                WorkerCommand::ToggleMute => {
                                    let (v, m) = audio::toggle_master_mute();
                                    let _ = ev_tx_c.send(WorkerEvent::VolumeOsd { volume: v, muted: m });
                                    notify_c();
                                }
                                WorkerCommand::MediaCmd(act) => {
                                    media::media_control(
                                        act,
                                        media_audio_only_c.load(Ordering::Relaxed),
                                    );
                                }
                                WorkerCommand::NudgeLyricOffset(delta_sec) => {
                                    let delta_ms = (delta_sec * 1000.0).round() as i32;
                                    let next = (lyric_offset_c.load(Ordering::Relaxed) + delta_ms)
                                        .clamp(-10_000, 10_000);
                                    lyric_offset_c.store(next, Ordering::Relaxed);
                                }
                                WorkerCommand::ResetLyricOffset => {
                                    lyric_offset_c.store(0, Ordering::Relaxed);
                                }
                                WorkerCommand::SuppressOsd(hide) => {
                                    suppress_win10_native_osd(hide);
                                }
                                WorkerCommand::DismissNotif(id) => {
                                    let mut d = dismissed_c.lock();
                                    d.dismissed_ids.insert(id);
                                    if d.dismissed_ids.len() > 512 {
                                        d.dismissed_ids.clear();
                                    }
                                    d.save();
                                }
                                WorkerCommand::ClearAllNotifs(max_id) => {
                                    let mut d = dismissed_c.lock();
                                    if max_id > d.cleared_before_id {
                                        d.cleared_before_id = max_id;
                                    }
                                    d.dismissed_ids.clear();
                                    d.save();
                                }
                                WorkerCommand::RefreshWeather(city) => {
                                    let _ = weather_tx_c.send(city);
                                }
                                WorkerCommand::UpdateConfig(new_cfg) => {
                                    *cfg_c.lock() = *new_cfg;
                                }
                            },
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                })
                .ok();
        }

        // Thread 2: Dedicated 160ms Media, Lyrics & Album Cover Poller
        {
            let stop_m = stop.clone();
            let ev_tx_m = event_tx.clone();
            let notify_m = notify_ui;
            let media_audio_only_m = media_audio_only.clone();
            let lyric_offset_m = lyric_offset_ms.clone();
            std::thread::Builder::new()
                .name("moonisle-media".into())
                .spawn(move || {
                    let mut monitor = media::MediaMonitor::with_offset(lyric_offset_m);
                    let mut last = monitor.query();
                    let mut fetched_cover = String::new();
                    let spawn_cover = |url: String, tx: Sender<WorkerEvent>| {
                        std::thread::Builder::new()
                            .name("moonisle-cover".into())
                            .spawn(move || {
                                if let Some((sharp, blur, luma, accent)) = media::fetch_cover_pair(&url) {
                                    let _ = tx.send(WorkerEvent::CoverReady {
                                        url,
                                        sharp: Arc::new(sharp),
                                        blur: Arc::new(blur),
                                        luma,
                                        accent,
                                    });
                                    notify_m();
                                }
                            })
                            .ok();
                    };
                    if !last.cover_url.is_empty() {
                        fetched_cover = last.cover_url.clone();
                        spawn_cover(fetched_cover.clone(), ev_tx_m.clone());
                    }
                    media_audio_only_m.store(last.audio_only, Ordering::Relaxed);
                    let _ = ev_tx_m.send(WorkerEvent::MediaUpdate(last.clone()));
                    notify_m();

                    while !stop_m.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(80));
                        let cur = monitor.query();
                        media_audio_only_m.store(cur.audio_only, Ordering::Relaxed);
                        if !cur.cover_url.is_empty() && cur.cover_url != fetched_cover {
                            fetched_cover = cur.cover_url.clone();
                            spawn_cover(fetched_cover.clone(), ev_tx_m.clone());
                        }
                        let changed = cur.active != last.active
                            || cur.playing != last.playing
                            || cur.title != last.title
                            || cur.artist != last.artist
                            || cur.app_name != last.app_name
                            || cur.dur_sec != last.dur_sec
                            || cur.audio_only != last.audio_only
                            || cur.lyric_cur != last.lyric_cur
                            || cur.lyric_next != last.lyric_next
                            || cur.lyric_words != last.lyric_words
                            || cur.cover_url != last.cover_url
                            || (cur.lyric_offset_sec - last.lyric_offset_sec).abs() > 0.01
                            || (cur.pos_sec - last.pos_sec).abs() >= 0.25;
                        if changed {
                            last = cur.clone();
                            let _ = ev_tx_m.send(WorkerEvent::MediaUpdate(cur));
                            notify_m();
                        }
                    }
                })
                .ok();
        }

        // Thread 3: Ultra-lightweight System / Stats / Privacy / Notif Poller (NO window scan, NO taskbar touch!)
        {
            let stop_p = stop.clone();
            let ev_tx_p = event_tx.clone();
            let notify_p = notify_ui;
            let dismissed_p = dismissed_notifs.clone();
            let cfg_p = cfg_shared.clone();
            let shared_b_p = shared_brightness.clone();
            std::thread::Builder::new()
                .name("moonisle-stats".into())
                .spawn(move || {
                    let mut sampler = StatsSampler::default();
                    let mut cached_notifs = Vec::new();
                    let mut cached_ai = collect_local_ai_quota(&cfg_p.lock().ai_quota);
                    let mut last_slow = Instant::now() - Duration::from_secs(10);

                    while !stop_p.load(Ordering::Relaxed) {
                        let cfg = cfg_p.lock().clone();
                        let audio = audio::query_audio_state();
                        let cur_brightness = shared_b_p.load(Ordering::Relaxed);
                        let stats = sampler.sample(cur_brightness);
                        let privacy = check_privacy_in_use();
                        let fs_active = is_fullscreen_active();

                        if last_slow.elapsed() >= Duration::from_secs(5) {
                            last_slow = Instant::now();
                            let raw_notifs = read_windows_notifications(25);
                            {
                                let d = dismissed_p.lock();
                                cached_notifs = raw_notifs
                                    .into_iter()
                                    .filter(|n| d.is_visible(n.id))
                                    .collect();
                            }
                            cached_ai = collect_local_ai_quota(&cfg.ai_quota);
                        }

                        let snap = AppSnapshot {
                            fullscreen_active: fs_active,
                            audio,
                            stats,
                            notifications: cached_notifs.clone(),
                            ai_quota: cached_ai.clone(),
                            dark_mode_os: is_os_dark_mode(),
                            desktop_icons_visible: get_desktop_icons_visible(),
                            night_shift: cfg.night_shift.enabled,
                            mic_in_use: privacy.0,
                            cam_in_use: privacy.1,
                            ..Default::default()
                        };
                        let _ = ev_tx_p.send(WorkerEvent::Snapshot(Box::new(snap)));
                        notify_p();

                        std::thread::sleep(Duration::from_millis(1200));
                    }
                })
                .ok();
        }

        // Thread 4: Bluetooth & BLE Battery Monitor (PnP + WinRT + GATT BAS 1.1)
        {
            let (bt_tx, bt_rx) = unbounded::<Vec<BluetoothDeviceInfo>>();
            bluetooth::spawn_bluetooth_monitor(bt_tx, stop.clone());
            let ev_tx_bt = event_tx.clone();
            let stop_bt = stop.clone();
            let notify_bt = notify_ui;
            std::thread::Builder::new()
                .name("moonisle-bt-ev".into())
                .spawn(move || {
                    while !stop_bt.load(Ordering::Relaxed) {
                        match bt_rx.recv_timeout(Duration::from_millis(300)) {
                            Ok(devices) => {
                                let _ = ev_tx_bt.send(WorkerEvent::BluetoothUpdate(devices));
                                notify_bt();
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                })
                .ok();
        }

        // Thread 5: Passive CapsLock / NumLock / IME Switch Monitor
        {
            let (in_tx, in_rx) = unbounded::<input_state::InputEvent>();
            input_state::spawn_input_monitor(in_tx, stop.clone());
            let ev_tx_in = event_tx.clone();
            let stop_in = stop.clone();
            let notify_in = notify_ui;
            std::thread::Builder::new()
                .name("moonisle-input-ev".into())
                .spawn(move || {
                    while !stop_in.load(Ordering::Relaxed) {
                        match in_rx.recv_timeout(Duration::from_millis(250)) {
                            Ok(ev) => {
                                let _ = ev_tx_in.send(WorkerEvent::InputStatusOsd {
                                    kind: ev.kind,
                                    active: ev.active,
                                    label: ev.label,
                                    badge: ev.badge,
                                });
                                notify_in();
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                })
                .ok();
        }

        // Thread 6: Open-Meteo Persistent Weather Poller (cached immediately, refreshes every 15 min)
        {
            let stop_w = stop.clone();
            let ev_tx_w = event_tx.clone();
            let notify_w = notify_ui;
            let cfg_w = cfg_shared.clone();
            std::thread::Builder::new()
                .name("moonisle-weather".into())
                .spawn(move || {
                    let mut city = cfg_w.lock().weather.city.clone();
                    if let Some(cached) = weather::load_cached_weather(&city) {
                        let _ = ev_tx_w.send(WorkerEvent::WeatherUpdate(cached));
                        notify_w();
                    }
                    let mut next_fetch = Instant::now();
                    while !stop_w.load(Ordering::Relaxed) {
                        let forced = match weather_rx.recv_timeout(Duration::from_millis(500)) {
                            Ok(new_city) => {
                                city = new_city;
                                true
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => false,
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        };
                        if forced || Instant::now() >= next_fetch {
                            match weather::fetch_weather(&city) {
                                Ok(snap) => {
                                    let _ = ev_tx_w.send(WorkerEvent::WeatherUpdate(snap));
                                    notify_w();
                                    next_fetch = Instant::now() + Duration::from_secs(900);
                                }
                                Err(err) => {
                                    let mut fallback = weather::load_cached_weather(&city).unwrap_or_default();
                                    fallback.error = err.to_string();
                                    let _ = ev_tx_w.send(WorkerEvent::WeatherUpdate(fallback));
                                    notify_w();
                                    next_fetch = Instant::now() + Duration::from_secs(120);
                                }
                            }
                        }
                    }
                })
                .ok();
        }

        Self {
            cmd_tx,
            event_rx,
            stop,
        }
    }

    pub fn send(&self, cmd: WorkerCommand) {
        let _ = self.cmd_tx.send(cmd);
    }
}

impl Drop for BackgroundRuntime {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
