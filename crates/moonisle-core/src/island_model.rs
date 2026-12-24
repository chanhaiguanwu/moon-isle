use crate::config::{BluetoothConfig, IslandConfig};
use crate::state::{BluetoothDeviceInfo, BtDeviceKind, IslandRuntimeState};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivityKind {
    Idle,
    Call,
    LanTransfer,
    Timer,
    Privacy,
    Media,
    Notification,
    Shelf,
    AiQuota,
    Note,
    KeepAwake,
    Net,
}

impl ActivityKind {
    pub fn priority(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Call | Self::LanTransfer => 100,
            Self::Timer => 90,
            Self::Privacy => 85,
            Self::Media => 60,
            Self::Notification => 40,
            Self::Note => 35,
            Self::Shelf => 30,
            Self::AiQuota => 25,
            Self::KeepAwake | Self::Net => 10,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompactSlot {
    pub kind: ActivityKind,
    pub slot: String,
    pub width: f32,
    pub tab: String,
    pub badge_text: String,
    pub is_alert: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IslandTab {
    pub id: String,
    pub label: String,
}

pub fn format_net_speed_short(bps: u64) -> String {
    if bps < 1024 {
        format!("{bps}B")
    } else if bps < 1_048_576 {
        let kb = bps as f64 / 1024.0;
        if bps < 10240 {
            format!("{kb:.1}K")
        } else {
            format!("{kb:.0}K")
        }
    } else {
        format!("{:.1}M", bps as f64 / 1_048_576.0)
    }
}

pub fn is_island_visible(cfg: &IslandConfig) -> bool {
    if !cfg.enabled {
        return false;
    }
    if cfg.collapse_when_all_off {
        let m = &cfg.modules;
        if !m.media.enabled
            && !m.timer.enabled
            && !m.weather.enabled
            && !m.bluetooth.enabled
            && !m.agent.enabled
            && !m.notif.enabled
            && !m.shelf.enabled
            && !m.note.enabled
            && !m.ai_quota.enabled
            && !m.quick.enabled
        {
            return false;
        }
    }
    true
}

pub fn get_visible_tabs(cfg: &IslandConfig) -> Vec<IslandTab> {
    let mut tabs = Vec::new();
    let mut seen_focus = false;

    for id in &cfg.order {
        match id.as_str() {
            "media" if cfg.modules.media.enabled => tabs.push(IslandTab {
                id: "media".into(),
                label: "媒体".into(),
            }),
            "timer" | "note" => {
                if !seen_focus && (cfg.modules.timer.enabled || cfg.modules.note.enabled) {
                    seen_focus = true;
                    let label = match (cfg.modules.timer.enabled, cfg.modules.note.enabled) {
                        (true, true) => "专注",
                        (true, false) => "计时",
                        (false, true) => "速记",
                        _ => unreachable!(),
                    };
                    tabs.push(IslandTab {
                        id: "focus".into(),
                        label: label.into(),
                    });
                }
            }
            "weather" if cfg.modules.weather.enabled => tabs.push(IslandTab {
                id: "weather".into(),
                label: "天气".into(),
            }),
            "bt" if cfg.modules.bluetooth.enabled => tabs.push(IslandTab {
                id: "bt".into(),
                label: "设备".into(),
            }),
            "agent" if cfg.modules.agent.enabled => tabs.push(IslandTab {
                id: "agent".into(),
                label: "CLI".into(),
            }),
            "notif" if cfg.modules.notif.enabled => tabs.push(IslandTab {
                id: "notif".into(),
                label: "通知".into(),
            }),
            "shelf" if cfg.modules.shelf.enabled => tabs.push(IslandTab {
                id: "shelf".into(),
                label: "暂存架".into(),
            }),
            "aiQuota" if cfg.modules.ai_quota.enabled => tabs.push(IslandTab {
                id: "ai".into(),
                label: "AI 额度".into(),
            }),
            "quick" if cfg.modules.quick.enabled => tabs.push(IslandTab {
                id: "quick".into(),
                label: "快捷".into(),
            }),
            _ => {}
        }
    }

    if tabs.is_empty() {
        tabs.push(IslandTab {
            id: "quick".into(),
            label: "快捷".into(),
        });
    }
    tabs
}

fn estimate_compact_text_px(text: &str) -> f32 {
    text.chars()
        .map(|c| if c.is_ascii() { 7.2 } else { 13.0 })
        .sum()
}

pub fn resolve_activities(cfg: &IslandConfig, st: &IslandRuntimeState) -> Vec<CompactSlot> {
    let mut found: Vec<(usize, CompactSlot)> = Vec::new();
    for id in &cfg.order {
        let mod_cfg = match id.as_str() {
            "media" => &cfg.modules.media,
            "timer" => &cfg.modules.timer,
            "notif" => &cfg.modules.notif,
            "shelf" => &cfg.modules.shelf,
            "note" => &cfg.modules.note,
            "aiQuota" => &cfg.modules.ai_quota,
            "quick" => &cfg.modules.quick,
            _ => continue,
        };
        if !mod_cfg.enabled || mod_cfg.display != "compact" {
            continue;
        }

        let order_index = cfg.order.iter().position(|entry| entry == id).unwrap_or(usize::MAX);
        match id.as_str() {
            "media" if st.media.active && !st.media.title.is_empty() => {
                let badge_text = if st.media.lyric_cur.is_empty() {
                    st.media.title.clone()
                } else {
                    st.media.lyric_cur.clone()
                };
                let width = (estimate_compact_text_px(&badge_text) + 64.0).clamp(224.0, 416.0);
                found.push((order_index, CompactSlot {
                    kind: ActivityKind::Media,
                    slot: "media".into(),
                    width,
                    tab: "media".into(),
                    badge_text,
                    is_alert: false,
                }));
            }
            "timer" if st.timer_running => {
                let mins = st.timer_remaining_sec / 60;
                let secs = st.timer_remaining_sec % 60;
                found.push((order_index, CompactSlot {
                    kind: ActivityKind::Timer,
                    slot: "timer".into(),
                    width: 174.0,
                    tab: "focus".into(),
                    badge_text: format!("{mins:02}:{secs:02}"),
                    is_alert: false,
                }));
            }
            "aiQuota" => {
                let text = if !st.ai_compact_text.is_empty() {
                    st.ai_compact_text.clone()
                } else {
                    "AI 监控".into()
                };
                found.push((order_index, CompactSlot {
                    kind: ActivityKind::AiQuota,
                    slot: "aiQuota".into(),
                    width: if st.ai_has_data { 196.0 } else { 162.0 },
                    tab: "ai".into(),
                    badge_text: text,
                    is_alert: st.ai_is_low,
                }));
            }
            "notif" => {
                if st.cam_in_use || st.mic_in_use {
                    found.push((order_index, CompactSlot {
                        kind: ActivityKind::Privacy,
                        slot: "privacy".into(),
                        width: 174.0,
                        tab: "notif".into(),
                        badge_text: if st.cam_in_use {
                            "摄像头使用中".into()
                        } else {
                            "麦克风使用中".into()
                        },
                        is_alert: true,
                    }));
                }
                if cfg.notif_badge && !st.dnd && st.notif_unread > 0 {
                    found.push((order_index, CompactSlot {
                        kind: ActivityKind::Notification,
                        slot: "notif".into(),
                        width: 168.0,
                        tab: "notif".into(),
                        badge_text: format!("{} 条通知", st.notif_unread),
                        is_alert: false,
                    }));
                }
            }
            "shelf" if !st.shelf_files.is_empty() => {
                found.push((order_index, CompactSlot {
                    kind: ActivityKind::Shelf,
                    slot: "shelf".into(),
                    width: 174.0,
                    tab: "shelf".into(),
                    badge_text: format!("{} 个文件", st.shelf_files.len()),
                    is_alert: false,
                }));
            }
            "note" => {
                let first = st.note.lines().next().unwrap_or("").trim();
                if !first.is_empty() {
                    let short: String = first.chars().take(16).collect();
                    found.push((order_index, CompactSlot {
                        kind: ActivityKind::Note,
                        slot: "note".into(),
                        width: 190.0,
                        tab: "focus".into(),
                        badge_text: short,
                        is_alert: false,
                    }));
                }
            }
            "quick" => {
                if st.keep_awake {
                    found.push((order_index, CompactSlot {
                        kind: ActivityKind::KeepAwake,
                        slot: "keepAwake".into(),
                        width: 162.0,
                        tab: "quick".into(),
                        badge_text: "常亮中".into(),
                        is_alert: false,
                    }));
                }
                if st.net_rx_bps >= 262_144 {
                    found.push((order_index, CompactSlot {
                        kind: ActivityKind::Net,
                        slot: "net".into(),
                        width: 166.0,
                        tab: "quick".into(),
                        badge_text: format!("↓{}", format_net_speed_short(st.net_rx_bps)),
                        is_alert: false,
                    }));
                }
            }
            _ => {}
        }
    }

    found.sort_by(|(order_a, slot_a), (order_b, slot_b)| {
        let priority_a = if slot_a.kind == ActivityKind::AiQuota && slot_a.is_alert {
            70
        } else {
            slot_a.kind.priority()
        };
        let priority_b = if slot_b.kind == ActivityKind::AiQuota && slot_b.is_alert {
            70
        } else {
            slot_b.kind.priority()
        };
        priority_b.cmp(&priority_a).then_with(|| order_a.cmp(order_b))
    });
    let mut seen = std::collections::HashSet::new();
    found
        .into_iter()
        .filter_map(|(_, slot)| seen.insert(slot.kind).then_some(slot))
        .collect()
}

pub const LEFT_WING_REST_GAP: f32 = 9.5;
pub const LEFT_WING_METABALL_MAX_GAP: f32 = 7.2;

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() <= f32::EPSILON {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[derive(Debug, Clone, Copy)]
pub struct LeftWingGeom {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub wing_cap_x: f32,
    pub wing_r: f32,
    pub pill_cap_x: f32,
    pub pill_r: f32,
    pub gap: f32,
    pub neck_tension: f32,
    pub rim_alpha: f32,
    pub shadow_alpha: f32,
    pub content_alpha: f32,
}

/// Computes the Apple-style cell/droplet mitosis geometry for the left resident wing.
/// `split_raw` drives droplet emergence from inside the main pill (allowing spring overshoot > 1.0);
/// `bloom_raw` independently blooms the circular droplet into the full weather/battery capsule.
pub fn compute_left_wing_geom(
    pill_x: f32,
    pill_cy: f32,
    pill_h: f32,
    is_notch: bool,
    full_lw: f32,
    split_raw: f32,
    bloom_raw: f32,
    split_vel: f32,
) -> LeftWingGeom {
    let s_raw = split_raw.clamp(0.0, 1.15);
    let s = s_raw.clamp(0.0, 1.0);
    let b_raw = bloom_raw.clamp(0.0, 1.12);
    let b = b_raw.clamp(0.0, 1.0);
    let full_h = 32.0_f32.min(pill_h);
    let pill_left_edge = if is_notch { pill_x + 7.0 } else { pill_x };
    let pill_r = if is_notch {
        (pill_h * 0.44).min(14.5)
    } else {
        pill_h * 0.5
    };
    let pill_cap_x = pill_left_edge + pill_r;

    let base_h = full_h * (0.64 + 0.36 * smoothstep(0.0, 0.48, s));
    let speed_stretch = (split_vel.abs() * 0.22).clamp(0.0, 1.0) * (1.0 - b * 0.78);
    let lh = (base_h - speed_stretch * 1.8).clamp(16.0, full_h + 1.5);
    let circle_w = lh + speed_stretch * 3.0;
    let lw = (circle_w + (full_lw - circle_w) * b_raw).max(lh);

    let wing_r = lh * 0.5;
    let start_cap_x = pill_left_edge + 11.0;
    let end_cap_x = pill_left_edge - LEFT_WING_REST_GAP - wing_r;
    let travel_t = if s_raw <= 1.0 {
        s_raw.powf(0.84)
    } else {
        1.0 + (s_raw - 1.0) * 0.84
    };
    let wing_cap_x = start_cap_x + (end_cap_x - start_cap_x) * travel_t;
    let lr_right = wing_cap_x + wing_r;
    let x = lr_right - lw;
    let y = (pill_cy - lh * 0.5).max(1.0);

    let gap = (pill_cap_x - wing_cap_x) - (pill_r + wing_r);
    let neck_tension = if gap < LEFT_WING_METABALL_MAX_GAP
        && (pill_cap_x - wing_cap_x) > (pill_r - wing_r).abs() + 0.5
    {
        (1.0 - (gap.max(0.0) / LEFT_WING_METABALL_MAX_GAP)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let rim_alpha = smoothstep(
        LEFT_WING_METABALL_MAX_GAP * 0.78,
        LEFT_WING_METABALL_MAX_GAP + 1.8,
        gap,
    );
    let shadow_alpha = smoothstep(0.18, 0.72, s);
    let content_alpha = smoothstep(0.36, 0.94, b);

    LeftWingGeom {
        x,
        y,
        w: lw,
        h: lh,
        wing_cap_x,
        wing_r,
        pill_cap_x,
        pill_r,
        gap,
        neck_tension,
        rim_alpha,
        shadow_alpha,
        content_alpha,
    }
}

pub fn resident_hover_split_target(
    cfg: &IslandConfig,
    eligible: bool,
    hover_inside: bool,
    current_target: bool,
    since_elapsed: Duration,
) -> Option<bool> {
    if !cfg.resident_hover_reveal || !eligible {
        return current_target.then_some(false);
    }
    if hover_inside == current_target {
        return None;
    }
    let dwell = if hover_inside {
        Duration::from_millis(120)
    } else {
        Duration::from_millis(300)
    };
    (since_elapsed >= dwell).then_some(hover_inside)
}

pub fn select_resident_bt_devices(
    devices: &[BluetoothDeviceInfo],
    cfg: &BluetoothConfig,
) -> Vec<BluetoothDeviceInfo> {
    if !cfg.enabled || !cfg.resident_enabled {
        return Vec::new();
    }
    let limit = cfg.max_resident.clamp(1, 4) as usize;
    let connected: Vec<&BluetoothDeviceInfo> = devices
        .iter()
        .filter(|d| d.connected && d.kind != BtDeviceKind::Phone)
        .collect();
    let mut picked: Vec<BluetoothDeviceInfo> = Vec::new();
    for pin_id in &cfg.pinned_ids {
        if picked.len() >= limit {
            break;
        }
        if let Some(d) = connected.iter().find(|d| &d.id == pin_id) {
            picked.push((*d).clone());
        }
    }
    if picked.len() < limit {
        let mut rest: Vec<&BluetoothDeviceInfo> = connected
            .iter()
            .copied()
            .filter(|d| d.battery.is_some() && !picked.iter().any(|p| p.id == d.id))
            .collect();
        rest.sort_by_key(|d| (d.battery.unwrap_or(101), d.name.as_str()));
        for d in rest {
            if picked.len() >= limit {
                break;
            }
            picked.push(d.clone());
        }
    }
    if picked.is_empty() {
        let mut fallback: Vec<&BluetoothDeviceInfo> = connected
            .into_iter()
            .filter(|d| {
                matches!(
                    d.kind,
                    BtDeviceKind::Headphones
                        | BtDeviceKind::Earbuds
                        | BtDeviceKind::Mouse
                        | BtDeviceKind::Keyboard
                        | BtDeviceKind::Gamepad
                )
            })
            .collect();
        fallback.sort_by_key(|d| d.name.as_str());
        for d in fallback.into_iter().take(limit) {
            picked.push(d.clone());
        }
    }
    picked
}

pub fn resolve_compact_slot(cfg: &IslandConfig, st: &IslandRuntimeState) -> CompactSlot {
    resolve_activities(cfg, st).into_iter().next().unwrap_or(CompactSlot {
        kind: ActivityKind::Idle,
        slot: "idle".into(),
        width: 136.0,
        tab: String::new(),
        badge_text: String::new(),
        is_alert: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_has_priority_over_media_and_media_remains_secondary() {
        let cfg = IslandConfig::default();
        let mut st = IslandRuntimeState::default();
        st.media.active = true;
        st.media.title = "Night Drive".into();
        st.timer_running = true;
        st.timer_remaining_sec = 900;
        let slot = resolve_compact_slot(&cfg, &st);
        assert_eq!(slot.slot, "timer");
        assert_eq!(slot.width, 174.0);
        let activities = resolve_activities(&cfg, &st);
        assert_eq!(activities.len(), 2);
        assert_eq!(activities[0].kind, ActivityKind::Timer);
        assert_eq!(activities[1].kind, ActivityKind::Media);
        assert!((224.0..=416.0).contains(&activities[1].width));
    }

    #[test]
    fn privacy_indicator_takes_notif_slot() {
        let cfg = IslandConfig::default();
        let mut st = IslandRuntimeState::default();
        st.mic_in_use = true;
        let slot = resolve_compact_slot(&cfg, &st);
        assert_eq!(slot.slot, "privacy");
        assert!(slot.is_alert);
    }

    #[test]
    fn privacy_and_notification_can_coexist() {
        let cfg = IslandConfig::default();
        let mut st = IslandRuntimeState::default();
        st.mic_in_use = true;
        st.notif_unread = 3;

        let activities = resolve_activities(&cfg, &st);
        assert_eq!(activities.len(), 2);
        assert_eq!(activities[0].kind, ActivityKind::Privacy);
        assert_eq!(activities[1].kind, ActivityKind::Notification);
    }

    #[test]
    fn duplicate_order_entries_do_not_duplicate_activities() {
        let mut cfg = IslandConfig::default();
        cfg.order = vec!["timer".into(), "timer".into()];
        let mut st = IslandRuntimeState::default();
        st.timer_running = true;

        let activities = resolve_activities(&cfg, &st);
        assert_eq!(activities.len(), 1);
        assert_eq!(activities[0].kind, ActivityKind::Timer);
    }

    #[test]
    fn no_active_activities_resolves_to_idle() {
        let mut cfg = IslandConfig::default();
        cfg.modules.ai_quota.enabled = false;
        let st = IslandRuntimeState::default();

        assert!(resolve_activities(&cfg, &st).is_empty());
        let slot = resolve_compact_slot(&cfg, &st);
        assert_eq!(slot.slot, "idle");
    }

    #[test]
    fn resident_bt_limits_to_two_lowest_battery_and_excludes_phones() {
        let cfg = BluetoothConfig::default();
        assert_eq!(cfg.max_resident, 2);
        let devices = vec![
            BluetoothDeviceInfo {
                id: "phone".into(),
                name: "iPhone".into(),
                kind: BtDeviceKind::Phone,
                battery: Some(5),
                connected: true,
                ..Default::default()
            },
            BluetoothDeviceInfo {
                id: "kb".into(),
                name: "Keyboard".into(),
                kind: BtDeviceKind::Keyboard,
                battery: Some(90),
                connected: true,
                ..Default::default()
            },
            BluetoothDeviceInfo {
                id: "mouse".into(),
                name: "Mouse".into(),
                kind: BtDeviceKind::Mouse,
                battery: Some(25),
                connected: true,
                ..Default::default()
            },
            BluetoothDeviceInfo {
                id: "buds".into(),
                name: "AirPods Pro".into(),
                kind: BtDeviceKind::Earbuds,
                battery: Some(60),
                connected: true,
                ..Default::default()
            },
            BluetoothDeviceInfo {
                id: "off".into(),
                name: "Offline".into(),
                kind: BtDeviceKind::Mouse,
                battery: Some(1),
                connected: false,
                ..Default::default()
            },
        ];
        let res = select_resident_bt_devices(&devices, &cfg);
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].id, "mouse");
        assert_eq!(res[1].id, "buds");
    }

    #[test]
    fn resident_hover_split_respects_dwell_and_eligibility() {
        let cfg = IslandConfig::default();
        assert!(cfg.resident_hover_reveal);
        assert_eq!(
            resident_hover_split_target(&cfg, true, true, false, Duration::from_millis(119)),
            None
        );
        assert_eq!(
            resident_hover_split_target(&cfg, true, true, false, Duration::from_millis(120)),
            Some(true)
        );
        assert_eq!(
            resident_hover_split_target(&cfg, true, false, true, Duration::from_millis(299)),
            None
        );
        assert_eq!(
            resident_hover_split_target(&cfg, true, false, true, Duration::from_millis(300)),
            Some(false)
        );
        assert_eq!(
            resident_hover_split_target(&cfg, false, true, true, Duration::from_millis(0)),
            Some(false)
        );
        let mut off = IslandConfig::default();
        off.resident_hover_reveal = false;
        assert_eq!(
            resident_hover_split_target(&off, true, true, false, Duration::from_secs(1)),
            None
        );
    }

    #[test]
    fn resident_bt_honors_pinned_ids_first() {
        let mut cfg = BluetoothConfig::default();
        cfg.pinned_ids = vec!["kb".into()];
        let devices = vec![
            BluetoothDeviceInfo {
                id: "kb".into(),
                name: "Keyboard".into(),
                kind: BtDeviceKind::Keyboard,
                battery: Some(90),
                connected: true,
                ..Default::default()
            },
            BluetoothDeviceInfo {
                id: "mouse".into(),
                name: "Mouse".into(),
                kind: BtDeviceKind::Mouse,
                battery: Some(25),
                connected: true,
                ..Default::default()
            },
            BluetoothDeviceInfo {
                id: "buds".into(),
                name: "AirPods".into(),
                kind: BtDeviceKind::Earbuds,
                battery: Some(60),
                connected: true,
                ..Default::default()
            },
        ];
        let res = select_resident_bt_devices(&devices, &cfg);
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].id, "kb");
        assert_eq!(res[1].id, "mouse");
    }

    #[test]
    fn left_wing_geom_mitosis_invariants() {
        let pill_x = 300.0;
        let pill_cy = 18.0;
        let pill_h = 32.0;
        let full_lw = 148.0;

        let tucked = compute_left_wing_geom(pill_x, pill_cy, pill_h, false, full_lw, 0.0, 0.0, 0.0);
        assert!(tucked.x >= pill_x, "tucked droplet must start inside pill, x={}", tucked.x);
        assert_eq!(tucked.rim_alpha, 0.0);
        assert_eq!(tucked.content_alpha, 0.0);

        let budding = compute_left_wing_geom(pill_x, pill_cy, pill_h, false, full_lw, 0.65, 0.2, 3.0);
        assert!(budding.neck_tension > 0.0, "expected metaball neck while emerging");
        assert_eq!(budding.rim_alpha, 0.0, "rim must stay hidden while liquid neck is attached");

        let settled = compute_left_wing_geom(pill_x, pill_cy, pill_h, false, full_lw, 1.0, 1.0, 0.0);
        assert!(settled.gap >= LEFT_WING_METABALL_MAX_GAP);
        assert_eq!(settled.neck_tension, 0.0);
        assert_eq!(settled.rim_alpha, 1.0);
        assert_eq!(settled.content_alpha, 1.0);
        assert!((settled.w - full_lw).abs() < 0.01);

        let overshoot = compute_left_wing_geom(pill_x, pill_cy, pill_h, false, full_lw, 1.06, 1.04, 0.5);
        assert!(overshoot.x < settled.x);
        assert_eq!(overshoot.neck_tension, 0.0);
        assert!(overshoot.x.is_finite() && overshoot.w.is_finite() && overshoot.h.is_finite());
    }
}
