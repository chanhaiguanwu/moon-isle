use crate::config::IslandConfig;
use crate::state::IslandRuntimeState;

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
}
