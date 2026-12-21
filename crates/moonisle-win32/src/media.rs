use crate::icons::IconBitmap;
use crate::util::to_wide;
use crate::wallpapers::extract_wallpaper_thumb_bgra;
use crate::winhttp::{http_get_bytes, http_get_with_headers};
use chrono::{Local, NaiveDateTime};
use crossbeam_channel::{unbounded, Receiver, Sender};
use moonisle_core::state::{LyricWordSpan, MediaState};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Globalization::{MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE,
    VK_MEDIA_PREV_TRACK,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

const BODIAN_LOG_DIR: &str = r"cn.wenyu.bodian\bodian_pc\bdlog";
const BODIAN_LOG_TAIL: u64 = 8 * 1024 * 1024;
const BODIAN_LOG_GAP: u64 = 4 * 1024 * 1024;
const BODIAN_INFO_PREFIX: &str = "歌曲的完整参数信息:{";
const BODIAN_TITLE: &str = "波点音乐";
const BODIAN_START_LATENCY_SEC: f64 = 0.35;

#[derive(Clone, Default)]
struct BodianSong {
    id: String,
    title: String,
    artist: String,
    dur_sec: f64,
    cover_url: String,
}

#[derive(Default)]
struct BodianMonitor {
    running: bool,
    path: Option<PathBuf>,
    offset: u64,
    pending: Vec<u8>,
    song: Option<BodianSong>,
    playing: bool,
    played_secs: f64,
    play_started: Option<NaiveDateTime>,
}

impl BodianMonitor {
    fn reset_playback(&mut self) {
        self.song = None;
        self.playing = false;
        self.played_secs = 0.0;
        self.play_started = None;
    }

    fn refresh(&mut self) {
        self.running = bodian_window_exists();
        if !self.running {
            return;
        }
        let Some(dir) = bodian_log_dir() else {
            return;
        };
        let Some(latest) = latest_log(&dir) else {
            return;
        };

        if self.path.as_deref() != Some(latest.as_path()) {
            self.path = Some(latest.clone());
            self.offset = 0;
            self.pending.clear();
            self.reset_playback();
        }

        let Ok(meta) = fs::metadata(&latest) else {
            return;
        };
        let len = meta.len();
        if len < self.offset {
            self.offset = 0;
            self.pending.clear();
            self.reset_playback();
        }
        if len == self.offset {
            return;
        }

        let offset_before = self.offset;
        let mut start = offset_before;
        if offset_before == 0 && len > BODIAN_LOG_TAIL {
            start = len - BODIAN_LOG_TAIL;
        } else if len.saturating_sub(offset_before) > BODIAN_LOG_GAP {
            start = len - BODIAN_LOG_GAP;
            self.pending.clear();
            self.reset_playback();
        }
        let discard_partial = start > offset_before && start > 0;

        let Ok(mut file) = File::open(&latest) else {
            return;
        };
        if file.seek(SeekFrom::Start(start)).is_err() {
            return;
        }
        let mut buf = Vec::new();
        if file.read_to_end(&mut buf).is_err() {
            return;
        }
        if buf.is_empty() {
            return;
        }
        self.offset = start + buf.len() as u64;

        let mut combined = std::mem::take(&mut self.pending);
        combined.extend_from_slice(&buf);

        let mut rest: &[u8] = &combined;
        if discard_partial {
            if let Some(idx) = rest.iter().position(|&b| b == b'\n') {
                rest = &rest[idx + 1..];
            } else {
                self.pending = rest.to_vec();
                return;
            }
        }

        while let Some(idx) = rest.iter().position(|&b| b == b'\n') {
            let line = &rest[..idx];
            rest = &rest[idx + 1..];
            let line = decode_log_line(line);
            self.parse_line(line.trim_end_matches('\r'));
        }

        if rest.is_empty() {
            self.pending.clear();
        } else if rest.len() <= 262_144 {
            self.pending = rest.to_vec();
        } else {
            self.pending.clear();
        }
    }

    fn parse_line(&mut self, raw: &str) {
        let line = raw.trim_start_matches('\u{feff}');
        if line.is_empty() {
            return;
        }
        let ts = parse_timestamp(line);

        if let Some(pos) = line.find(BODIAN_INFO_PREFIX) {
            let json = &line[pos + BODIAN_INFO_PREFIX.len()..];
            let id = json
                .strip_prefix("id: ")
                .and_then(|r| r.split(',').next())
                .unwrap_or("")
                .trim();
            let title = field_between(json, "name: ", ", albumId:").unwrap_or("");
            let artist = field_between(json, "artist: ", ", artistId:").unwrap_or("");
            let dur_sec = field_between(json, "duration: ", ",")
                .and_then(|v| v.trim().parse::<f64>().ok())
                .unwrap_or(0.0);
            let cover_url = field_between(json, "albumPic120: ", ",")
                .or_else(|| field_between(json, "albumPic: ", ","))
                .unwrap_or("")
                .trim();
            if !title.is_empty() {
                self.song = Some(BodianSong {
                    id: id.to_string(),
                    title: title.to_string(),
                    artist: artist.to_string(),
                    dur_sec,
                    cover_url: cover_url.to_string(),
                });
                // Do NOT start counting before _playSongInPlayer + mpv playing event=true
                self.playing = false;
                self.played_secs = 0.0;
                self.play_started = None;
            }
            return;
        }

        if let Some(rest) = line.split("new song info id:").nth(1) {
            if let Some(sp) = rest.find(" name:") {
                let id = rest[..sp].trim();
                let title = rest[sp + " name:".len()..].trim();
                if !title.is_empty() {
                    let (artist, dur_sec, cover_url) = self
                        .song
                        .as_ref()
                        .filter(|s| s.id == id)
                        .map(|s| (s.artist.clone(), s.dur_sec, s.cover_url.clone()))
                        .unwrap_or_else(|| (String::new(), 0.0, String::new()));
                    self.song = Some(BodianSong {
                        id: id.to_string(),
                        title: title.to_string(),
                        artist,
                        dur_sec,
                        cover_url,
                    });
                    self.playing = false;
                    self.played_secs = 0.0;
                    self.play_started = None;
                }
            }
            return;
        }

        if line.contains("_playSongInPlayer") {
            self.playing = false;
            self.played_secs = 0.0;
            self.play_started = None;
            return;
        }

        if line.contains("mpv completed event=true") {
            self.playing = false;
            self.play_started = None;
            self.played_secs = 0.0;
            return;
        }

        if line.contains("mpv playing event=") {
            let playing = line.contains("mpv playing event=true");
            if playing {
                if !self.playing {
                    self.playing = true;
                    self.play_started = ts;
                } else if self.play_started.is_none() {
                    self.play_started = ts;
                }
            } else if self.playing {
                if let (Some(start), Some(end)) = (self.play_started, ts) {
                    let delta = (end - start).num_milliseconds().max(0) as f64 / 1000.0;
                    self.played_secs += delta;
                }
                self.playing = false;
                self.play_started = None;
            }
            return;
        }

        if line.contains("BOD_PLAY_MUSIC") {
            let rid = field_between(line, "RID:", "|").unwrap_or("");
            if !rid.is_empty() {
                if let Some(song) = self.song.as_mut() {
                    if song.id == rid {
                        if song.artist.is_empty() {
                            if let Some(ar) = field_between(line, "AR:", "|") {
                                song.artist = ar.to_string();
                            }
                        }
                        if song.dur_sec <= 0.0 {
                            if let Some(dur) = field_between(line, "DUR:", "|")
                                .and_then(|v| v.trim().parse::<f64>().ok())
                            {
                                song.dur_sec = dur;
                            }
                        }
                        if song.title.is_empty() {
                            if let Some(na) = field_between(line, "NA:", "|") {
                                song.title = na.to_string();
                            }
                        }
                    }
                }
            }
        }
    }

    fn position(&self, now: NaiveDateTime) -> f64 {
        let mut pos = self.played_secs;
        if self.playing {
            if let Some(start) = self.play_started {
                let delta = (now - start).num_milliseconds().max(0) as f64 / 1000.0;
                pos += delta;
            }
        }
        pos = (pos - BODIAN_START_LATENCY_SEC).max(0.0);
        if let Some(song) = &self.song {
            if song.dur_sec > 0.0 {
                pos = pos.min(song.dur_sec);
            }
        }
        pos.max(0.0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    None,
    Smtc,
    Bodian,
}

#[derive(Clone, Default)]
struct LyricLine {
    start: f64,
    text: String,
    words: Vec<LyricWordSpan>,
}

struct SmtcAnchor {
    key: String,
    pos: f64,
    at: Instant,
    last_raw: f64,
}

pub struct MediaMonitor {
    bodian: BodianMonitor,
    last_source: SourceKind,
    smtc_anchor: Option<SmtcAnchor>,
    lyric_key: String,
    lyric_lines: Arc<Vec<LyricLine>>,
    lyric_tx: Sender<(String, Arc<Vec<LyricLine>>)>,
    lyric_rx: Receiver<(String, Arc<Vec<LyricLine>>)>,
    lyric_offset_ms: Arc<AtomicI32>,
}

impl MediaMonitor {
    pub fn new() -> Self {
        Self::with_offset(Arc::new(AtomicI32::new(0)))
    }

    pub fn with_offset(lyric_offset_ms: Arc<AtomicI32>) -> Self {
        let (lyric_tx, lyric_rx) = unbounded();
        Self {
            bodian: BodianMonitor::default(),
            last_source: SourceKind::None,
            smtc_anchor: None,
            lyric_key: String::new(),
            lyric_lines: Arc::new(Vec::new()),
            lyric_tx,
            lyric_rx,
            lyric_offset_ms,
        }
    }

    pub fn query(&mut self) -> MediaState {
        self.bodian.refresh();
        let smtc = query_smtc_state();

        let bodian_available = self.bodian.running && self.bodian.song.is_some();
        let bodian_playing = bodian_available && self.bodian.playing;
        let use_bodian = if bodian_playing {
            true
        } else if smtc.playing {
            false
        } else if self.last_source == SourceKind::Bodian && bodian_available {
            true
        } else {
            !smtc.active && bodian_available
        };

        let mut rid: Option<String> = None;
        let mut state = if use_bodian {
            self.last_source = SourceKind::Bodian;
            if let Some(song) = &self.bodian.song {
                let now = Local::now().naive_local();
                if !song.id.is_empty() {
                    rid = Some(song.id.clone());
                }
                MediaState {
                    active: !song.title.is_empty(),
                    playing: self.bodian.playing,
                    title: song.title.clone(),
                    artist: song.artist.clone(),
                    app_name: BODIAN_TITLE.into(),
                    pos_sec: self.bodian.position(now),
                    dur_sec: song.dur_sec,
                    audio_only: true,
                    lyric_cur: String::new(),
                    lyric_next: String::new(),
                    lyric_progress: 0.0,
                    lyric_offset_sec: 0.0,
                    lyric_line_start: 0.0,
                    lyric_line_end: 0.0,
                    lyric_words: Vec::new(),
                    cover_url: song.cover_url.clone(),
                    cover_luma: 0.35,
                    cover_accent: [0, 0, 0],
                }
            } else {
                MediaState::default()
            }
        } else if smtc.active || smtc.playing {
            self.last_source = SourceKind::Smtc;
            smtc
        } else {
            MediaState::default()
        };

        while let Ok((key, lines)) = self.lyric_rx.try_recv() {
            if key == self.lyric_key {
                self.lyric_lines = lines;
            }
        }

        let lyric_key = if state.active && !state.title.is_empty() {
            if self.last_source == SourceKind::Smtc {
                let smtc_key = format!("smtc:{}|{}", state.title, state.artist);
                state.pos_sec =
                    self.smooth_smtc_pos(state.pos_sec, state.playing, state.dur_sec, &smtc_key);
            }
            match &rid {
                Some(r) => format!("rid:{r}"),
                None => String::new(),
            }
        } else {
            String::new()
        };

        if lyric_key != self.lyric_key {
            self.lyric_key = lyric_key.clone();
            self.lyric_lines = Arc::new(Vec::new());
            if !lyric_key.is_empty() {
                let title = state.title.clone();
                let artist = state.artist.clone();
                let tx = self.lyric_tx.clone();
                let key = lyric_key.clone();
                let rid = rid.clone();
                std::thread::Builder::new()
                    .name("macdesk-lyric".into())
                    .spawn(move || {
                        let lines = fetch_lyrics(rid.as_deref(), &title, &artist);
                        let _ = tx.send((key, Arc::new(lines)));
                    })
                    .ok();
            }
        }

        let offset_sec = self.lyric_offset_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let lyric_pos = (state.pos_sec + offset_sec).max(0.0);
        let (cur, next, prog, line_start, line_end, words) =
            lyric_snapshot(&self.lyric_lines, lyric_pos, state.dur_sec);
        state.lyric_cur = cur;
        state.lyric_next = next;
        state.lyric_progress = prog;
        state.lyric_offset_sec = offset_sec;
        state.lyric_line_start = line_start;
        state.lyric_line_end = line_end;
        state.lyric_words = words;
        state
    }

    fn smooth_smtc_pos(&mut self, raw: f64, playing: bool, dur: f64, key: &str) -> f64 {
        let now = Instant::now();
        let est = if playing {
            match self.smtc_anchor.as_ref() {
                Some(a) if a.key == key => {
                    if (raw - a.last_raw).abs() > 0.05 {
                        raw
                    } else {
                        a.pos + now.duration_since(a.at).as_secs_f64()
                    }
                }
                _ => raw,
            }
        } else {
            raw
        };
        let est = if dur > 1.0 { est.min(dur) } else { est }.max(0.0);
        self.smtc_anchor = Some(SmtcAnchor {
            key: key.to_string(),
            pos: est,
            at: now,
            last_raw: raw,
        });
        est
    }
}

fn lyric_snapshot(
    lines: &[LyricLine],
    pos: f64,
    dur_sec: f64,
) -> (String, String, f32, f64, f64, Vec<LyricWordSpan>) {
    if lines.is_empty() {
        return (String::new(), String::new(), 0.0, 0.0, 0.0, Vec::new());
    }
    if pos + 0.001 < lines[0].start {
        return (
            String::new(),
            lines[0].text.clone(),
            0.0,
            0.0,
            lines[0].start,
            Vec::new(),
        );
    }
    let idx = match lines
        .binary_search_by(|l| l.start.partial_cmp(&pos).unwrap_or(std::cmp::Ordering::Equal))
    {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    };
    let line = &lines[idx];
    let cur = line.text.clone();
    let next_line = lines.get(idx + 1);
    let next = next_line.map(|l| l.text.clone()).unwrap_or_default();
    let line_start = line.start;
    let line_end = next_line
        .map(|l| l.start)
        .unwrap_or_else(|| if dur_sec > line_start { dur_sec } else { line_start + 5.0 });
    let span = (line_end - line_start).max(0.4);
    let prog = if !line.words.is_empty() {
        let total_chars: usize = line.words.iter().map(|w| w.text.chars().count()).sum();
        if total_chars == 0 {
            ((pos - line_start) / span).clamp(0.0, 1.0) as f32
        } else {
            let mut done = 0.0f64;
            for w in &line.words {
                let c = w.text.chars().count() as f64;
                if pos <= w.start_sec {
                    break;
                }
                let wt = ((pos - w.start_sec) / w.dur_sec.max(0.04)).clamp(0.0, 1.0);
                done += c * wt;
            }
            (done / total_chars as f64).clamp(0.0, 1.0) as f32
        }
    } else {
        ((pos - line_start) / span).clamp(0.0, 1.0) as f32
    };
    (cur, next, prog, line_start, line_end, line.words.clone())
}

/// Downloads an album cover URL into a temp file, decodes via Windows Shell into BGRA,
/// computes perceptual luminance (0..1) for adaptive scrim darkening, and produces both
/// a crisp cover bitmap and a softly blurred full-bleed backdrop bitmap.
pub fn fetch_cover_pair(url: &str) -> Option<(IconBitmap, IconBitmap, f32, [u8; 3])> {
    let url = url.trim();
    if url.is_empty() || (!url.starts_with("http://") && !url.starts_with("https://")) {
        return None;
    }
    let mut candidates = vec![url.to_string()];
    if url.ends_with(".webp") {
        candidates.push(format!("{}.jpg", url.trim_end_matches(".webp")));
    }

    let cache_dir = std::env::temp_dir().join("macdesk-cover-cache");
    let _ = fs::create_dir_all(&cache_dir);

    for cand in candidates {
        let ext = if cand.ends_with(".png") {
            "png"
        } else if cand.ends_with(".webp") {
            "webp"
        } else {
            "jpg"
        };
        let mut h: u64 = 14695981039346656037;
        for b in cand.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(1099511628211);
        }
        let path = cache_dir.join(format!("{h:016x}.{ext}"));
        if !path.exists() {
            let Ok(bytes) = http_get_bytes(&cand, 5000) else {
                continue;
            };
            if bytes.len() < 128 {
                continue;
            }
            if fs::write(&path, &bytes).is_err() {
                continue;
            }
        }
        if let Some(sharp) = extract_wallpaper_thumb_bgra(&path.to_string_lossy(), 160, 160) {
            let luma = compute_bgra_luma(&sharp);
            let accent = compute_bgra_accent(&sharp);
            let blurred = box_blur_bgra(&sharp, 7, 3);
            return Some((sharp, blurred, luma, accent));
        }
    }
    None
}

fn compute_bgra_luma(bmp: &IconBitmap) -> f32 {
    if bmp.pixels.is_empty() {
        return 0.35;
    }
    let mut sum = 0.0f64;
    let mut count = 0u64;
    for px in bmp.pixels.chunks_exact(4).step_by(4) {
        let b = px[0] as f64 / 255.0;
        let g = px[1] as f64 / 255.0;
        let r = px[2] as f64 / 255.0;
        sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
        count += 1;
    }
    if count == 0 {
        0.35
    } else {
        (sum / count as f64).clamp(0.0, 1.0) as f32
    }
}

/// Extracts a vivid album-art dominant RGB color with Atoll-style minimum brightness
/// floor so text, timestamps, and halos remain crisp on pure `#000000` OLED black.
fn compute_bgra_accent(bmp: &IconBitmap) -> [u8; 3] {
    if bmp.pixels.is_empty() {
        return [232, 100, 60];
    }
    let mut sum_r = 0.0f64;
    let mut sum_g = 0.0f64;
    let mut sum_b = 0.0f64;
    let mut sum_w = 0.0f64;
    for px in bmp.pixels.chunks_exact(4).step_by(4) {
        let b = px[0] as f64 / 255.0;
        let g = px[1] as f64 / 255.0;
        let r = px[2] as f64 / 255.0;
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        if max_c < 0.14 || (max_c > 0.96 && (max_c - min_c) < 0.08) {
            continue;
        }
        let sat = if max_c > 0.0 {
            (max_c - min_c) / max_c
        } else {
            0.0
        };
        let w = 0.15 + sat * sat * 2.5;
        sum_r += r * w;
        sum_g += g * w;
        sum_b += b * w;
        sum_w += w;
    }
    if sum_w <= 0.01 {
        return [232, 100, 60];
    }
    let mut r = (sum_r / sum_w).clamp(0.0, 1.0);
    let mut g = (sum_g / sum_w).clamp(0.0, 1.0);
    let mut b = (sum_b / sum_w).clamp(0.0, 1.0);
    let max_ch = r.max(g).max(b);
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let mut scale = 1.0f64;
    if max_ch > 1e-4 && max_ch < 0.68 {
        scale = scale.max(0.68 / max_ch);
    }
    if luma > 1e-4 && luma < 0.45 {
        scale = scale.max(0.45 / luma);
    }
    r = (r * scale).clamp(0.0, 1.0);
    g = (g * scale).clamp(0.0, 1.0);
    b = (b * scale).clamp(0.0, 1.0);
    [
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    ]
}

fn box_blur_bgra(src: &IconBitmap, radius: usize, passes: usize) -> IconBitmap {
    let w = src.width as usize;
    let h = src.height as usize;
    if w == 0 || h == 0 || radius == 0 {
        return src.clone();
    }
    let mut a = src.pixels.clone();
    let mut b = vec![0u8; a.len()];
    let diam = (radius * 2 + 1) as u32;

    for _ in 0..passes {
        // Horizontal pass
        for y in 0..h {
            let row = y * w;
            let mut sb = 0u32;
            let mut sg = 0u32;
            let mut sr = 0u32;
            for dx in -(radius as isize)..=(radius as isize) {
                let x = dx.clamp(0, (w - 1) as isize) as usize;
                let idx = (row + x) * 4;
                sb += a[idx] as u32;
                sg += a[idx + 1] as u32;
                sr += a[idx + 2] as u32;
            }
            for x in 0..w {
                let out = (row + x) * 4;
                b[out] = (sb / diam) as u8;
                b[out + 1] = (sg / diam) as u8;
                b[out + 2] = (sr / diam) as u8;
                b[out + 3] = 255;

                let x_sub = x.saturating_sub(radius);
                let x_add = (x + radius + 1).min(w - 1);
                let i_sub = (row + x_sub) * 4;
                let i_add = (row + x_add) * 4;
                sb = sb + a[i_add] as u32 - a[i_sub] as u32;
                sg = sg + a[i_add + 1] as u32 - a[i_sub + 1] as u32;
                sr = sr + a[i_add + 2] as u32 - a[i_sub + 2] as u32;
            }
        }
        // Vertical pass
        for x in 0..w {
            let mut sb = 0u32;
            let mut sg = 0u32;
            let mut sr = 0u32;
            for dy in -(radius as isize)..=(radius as isize) {
                let y = dy.clamp(0, (h - 1) as isize) as usize;
                let idx = (y * w + x) * 4;
                sb += b[idx] as u32;
                sg += b[idx + 1] as u32;
                sr += b[idx + 2] as u32;
            }
            for y in 0..h {
                let out = (y * w + x) * 4;
                a[out] = (sb / diam) as u8;
                a[out + 1] = (sg / diam) as u8;
                a[out + 2] = (sr / diam) as u8;
                a[out + 3] = 255;

                let y_sub = y.saturating_sub(radius);
                let y_add = (y + radius + 1).min(h - 1);
                let i_sub = (y_sub * w + x) * 4;
                let i_add = (y_add * w + x) * 4;
                sb = sb + b[i_add] as u32 - b[i_sub] as u32;
                sg = sg + b[i_add + 1] as u32 - b[i_sub + 1] as u32;
                sr = sr + b[i_add + 2] as u32 - b[i_sub + 2] as u32;
            }
        }
    }

    IconBitmap {
        width: src.width,
        height: src.height,
        pixels: a,
    }
}

const BODIAN_LYRIC_DIR: &str = r"cn.wenyu.bodian\bodian_pc\cache\lyric";
const BODIAN_LYRIC_KEY: [u32; 12] = [
    0x42, 0x44, 0x31, 0x42, 0x59, 0x44, 0x48, 0x37, 0x39, 0x6E, 0x58, 0x5A,
];

fn fetch_lyrics(rid: Option<&str>, title: &str, artist: &str) -> Vec<LyricLine> {
    let Some(rid) = rid.map(str::trim).filter(|r| !r.is_empty()) else {
        return Vec::new();
    };
    if let Some(text) = read_cached_lyric(rid) {
        let lines = parse_lrc(&text);
        if !lines.is_empty() {
            return lines;
        }
    }
    fetch_lyrics_remote(rid, title.trim(), artist.trim())
}

fn read_cached_lyric(rid: &str) -> Option<String> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let path = PathBuf::from(base)
        .join(BODIAN_LYRIC_DIR)
        .join(format!("{rid}.lrc"));
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let encrypted = String::from_utf8_lossy(&bytes);
    let mut out = String::with_capacity(encrypted.len());
    for (i, ch) in encrypted.chars().enumerate() {
        let code = ch as u32 ^ BODIAN_LYRIC_KEY[i % BODIAN_LYRIC_KEY.len()];
        out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
    }
    Some(out)
}

fn fetch_lyrics_remote(rid: &str, title: &str, artist: &str) -> Vec<LyricLine> {
    let payload = format!(
        "type=lyric&req=2&lrcx=1&rid={rid}&songname={}&artist={}&corp=kuwo&fromchannel=bodian",
        url_encode(title),
        url_encode(artist)
    );
    let url = format!(
        "http://mlyric.kuwo.cn/mobi.s?f=bodian&q={}",
        base64_encode(payload.as_bytes())
    );
    let Ok(body) = http_get_with_headers(&url, "", 6000) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) else {
        return Vec::new();
    };
    let content = json
        .get("data")
        .and_then(|d| d.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    if content.is_empty() {
        return Vec::new();
    }
    let text = match base64_decode(content) {
        Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        None => content.to_string(),
    };
    parse_lrc(&text)
}

fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    let mut offset_sec: f64 = 0.0;
    let mut kuwo_key: Option<(i64, i64)> = None;

    for raw in text.lines() {
        let raw = raw.trim_end_matches('\r').trim();
        if raw.is_empty() {
            continue;
        }
        if let Some(rest) = raw
            .strip_prefix("[kuwo:")
            .or_else(|| raw.strip_prefix("[KUWO:"))
        {
            if let Some(end) = rest.find(']') {
                let code = rest[..end].trim();
                if let Ok(k) = i64::from_str_radix(code, 8) {
                    let k1 = k / 10;
                    let k2 = k % 10;
                    if k1 > 0 && k2 > 0 {
                        kuwo_key = Some((k1, k2));
                    }
                }
            }
            continue;
        }
        if let Some(rest) = raw
            .strip_prefix("[offset:")
            .or_else(|| raw.strip_prefix("[OFFSET:"))
        {
            if let Some(end) = rest.find(']') {
                if let Ok(ms) = rest[..end].trim().parse::<f64>() {
                    offset_sec = ms / 1000.0;
                }
            }
            continue;
        }
        let mut stamps = Vec::new();
        let mut rest = raw;
        loop {
            let Some(tag_rest) = rest.strip_prefix('[') else {
                break;
            };
            let Some(end) = tag_rest.find(']') else {
                break;
            };
            let Some(secs) = parse_lrc_stamp(&tag_rest[..end]) else {
                break;
            };
            stamps.push(secs);
            rest = tag_rest[end + 1..].trim_start();
        }
        if stamps.is_empty() {
            continue;
        }
        let rel_words = parse_word_spans(rest, kuwo_key);
        let text_part = if !rel_words.is_empty() {
            rel_words
                .iter()
                .map(|w| w.text.as_str())
                .collect::<String>()
                .trim()
                .to_string()
        } else {
            strip_word_tags(rest).trim().to_string()
        };
        if text_part.is_empty() {
            continue;
        }
        for start in stamps {
            let line_start = (start - offset_sec).max(0.0);
            let words = rel_words
                .iter()
                .map(|w| LyricWordSpan {
                    text: w.text.clone(),
                    start_sec: (line_start + w.start_sec).max(0.0),
                    dur_sec: w.dur_sec,
                })
                .collect();
            lines.push(LyricLine {
                start: line_start,
                text: text_part.clone(),
                words,
            });
        }
    }
    lines.sort_by(|a, b| {
        a.start
            .partial_cmp(&b.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    lines
}

/// Parses Kuwo/Bodian `<a,b>text` word timings using `[kuwo:octal]` key `(k1, k2)`,
/// returning spans whose `start_sec` is relative to the line start.
fn parse_word_spans(body: &str, kuwo_key: Option<(i64, i64)>) -> Vec<LyricWordSpan> {
    if !body.contains('<') {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find('<') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('>') else {
            break;
        };
        let tag = &after_open[..close];
        let after_close = &after_open[close + 1..];
        let next_open = after_close.find('<').unwrap_or(after_close.len());
        let word_text = &after_close[..next_open];
        rest = &after_close[next_open..];

        if word_text.is_empty() {
            continue;
        }
        let mut parts = tag.split(',');
        let Some(a) = parts.next().and_then(|s| s.trim().parse::<i64>().ok()) else {
            continue;
        };
        let Some(b) = parts.next().and_then(|s| s.trim().parse::<i64>().ok()) else {
            continue;
        };

        let (offset_ms, dur_ms) = if let Some((k1, k2)) = kuwo_key {
            let off = (a + b) as f64 / (2.0 * k1 as f64);
            let dur = (a - b) as f64 / (2.0 * k2 as f64);
            (off, dur)
        } else if a >= 0 && b > 0 {
            (a as f64, b as f64)
        } else {
            continue;
        };

        if !offset_ms.is_finite() || !dur_ms.is_finite() {
            continue;
        }
        let dur_sec = if word_text.trim().is_empty() && dur_ms <= 0.0 {
            0.0
        } else {
            (dur_ms / 1000.0).clamp(0.04, 15.0)
        };
        out.push(LyricWordSpan {
            text: word_text.to_string(),
            start_sec: (offset_ms / 1000.0).max(0.0),
            dur_sec,
        });
    }
    out
}

fn parse_lrc_stamp(tag: &str) -> Option<f64> {
    let (mins, rest) = tag.split_once(':')?;
    let mins: f64 = mins.trim().parse().ok()?;
    let rest = rest.trim();
    let (secs, frac) = match rest.split_once('.') {
        Some((s, f)) => (s, f),
        None => (rest, ""),
    };
    let secs: f64 = secs.trim().parse().ok()?;
    let frac = frac.trim();
    let frac_val = if frac.is_empty() {
        0.0
    } else {
        let digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            0.0
        } else {
            let base = 10f64.powi(digits.len() as i32);
            digits.parse::<f64>().ok()? / base
        }
    };
    Some(mins * 60.0 + secs + frac_val)
}

fn strip_word_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for &b in text.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

const B64_CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_CHARS[(n >> 18) as usize & 63] as char);
        out.push(B64_CHARS[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64_CHARS[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_CHARS[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1u32 << bits) - 1;
        }
    }
    Some(out)
}

fn decode_log_line(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => decode_gbk(bytes),
    }
}

fn decode_gbk(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    unsafe {
        let len = MultiByteToWideChar(936, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None);
        if len <= 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        let mut buf = vec![0u16; len as usize];
        let written = MultiByteToWideChar(
            936,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(buf.as_mut_slice()),
        );
        if written <= 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        String::from_utf16_lossy(&buf[..written as usize])
    }
}

fn query_smtc_state() -> MediaState {
    let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
        return MediaState::default();
    };
    let Ok(mgr) = op.join() else {
        return MediaState::default();
    };
    let Ok(session) = mgr.GetCurrentSession() else {
        return MediaState::default();
    };
    read_smtc_state(&session)
}

fn read_smtc_state(session: &GlobalSystemMediaTransportControlsSession) -> MediaState {
    let app_name = session
        .SourceAppUserModelId()
        .map(|s| s.to_string())
        .unwrap_or_default();
    let playing = session
        .GetPlaybackInfo()
        .and_then(|p| p.PlaybackStatus())
        .map(|s| s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
        .unwrap_or(false);

    let (title, artist) = session
        .TryGetMediaPropertiesAsync()
        .ok()
        .and_then(|o| o.join().ok())
        .map(|props| {
            (
                props.Title().map(|s| s.to_string()).unwrap_or_default(),
                props.Artist().map(|s| s.to_string()).unwrap_or_default(),
            )
        })
        .unwrap_or_default();

    let (pos_sec, dur_sec) = session
        .GetTimelineProperties()
        .ok()
        .map(|tl| {
            let pos = tl
                .Position()
                .map(|d| d.Duration as f64 / 10_000_000.0)
                .unwrap_or(0.0);
            let end = tl
                .EndTime()
                .map(|d| d.Duration as f64 / 10_000_000.0)
                .unwrap_or(0.0);
            (pos.max(0.0), end.max(0.0))
        })
        .unwrap_or((0.0, 0.0));

    MediaState {
        active: !title.is_empty() || playing,
        playing,
        title,
        artist,
        app_name,
        pos_sec,
        dur_sec,
        audio_only: false,
        lyric_cur: String::new(),
        lyric_next: String::new(),
        lyric_progress: 0.0,
        lyric_offset_sec: 0.0,
        lyric_line_start: 0.0,
        lyric_line_end: 0.0,
        lyric_words: Vec::new(),
        cover_url: String::new(),
        cover_luma: 0.35,
        cover_accent: [0, 0, 0],
    }
}

pub fn media_control(action: &str, audio_only: bool) {
    if audio_only {
        send_media_key(action);
        return;
    }
    if let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() {
        if let Ok(mgr) = op.join() {
            if let Ok(session) = mgr.GetCurrentSession() {
                let _ = match action {
                    "toggle" | "playpause" => session
                        .TryTogglePlayPauseAsync()
                        .ok()
                        .and_then(|o| o.join().ok()),
                    "next" => session
                        .TrySkipNextAsync()
                        .ok()
                        .and_then(|o| o.join().ok()),
                    "prev" => session
                        .TrySkipPreviousAsync()
                        .ok()
                        .and_then(|o| o.join().ok()),
                    _ => None,
                };
            }
        }
    }
}

fn send_media_key(action: &str) {
    let vk = match action {
        "toggle" | "playpause" => VK_MEDIA_PLAY_PAUSE.0 as u8,
        "next" => VK_MEDIA_NEXT_TRACK.0 as u8,
        "prev" => VK_MEDIA_PREV_TRACK.0 as u8,
        _ => return,
    };
    unsafe {
        keybd_event(vk, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
    }
}

fn field_between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let start_pos = text.find(start)? + start.len();
    let rest = &text[start_pos..];
    let end_pos = rest.find(end)?;
    Some(rest[..end_pos].trim())
}

fn parse_timestamp(line: &str) -> Option<NaiveDateTime> {
    let stamp = line.get(..23)?;
    NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S%.3f").ok()
}

fn bodian_log_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|p| p.join(BODIAN_LOG_DIR))
}

fn latest_log(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("log_") || !name.ends_with(".log") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if best.as_ref().map_or(true, |(t, _)| modified > *t) {
            best = Some((modified, entry.path()));
        }
    }
    best.map(|(_, path)| path)
}

fn bodian_window_exists() -> bool {
    let class = to_wide("BODIAN_FLUTTER_WIN32_WINDOW");
    let title = to_wide(BODIAN_TITLE);
    unsafe {
        FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()).is_ok()
            || FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kuwo_octal_word_timings() {
        let sample = "[kuwo:114]\n[00:17.872]<1050,-1050>石<2191,259>板<3342,1362>桥\n";
        let lines = parse_lrc(sample);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "石板桥");
        assert_eq!(lines[0].words.len(), 3);
        assert!((lines[0].words[0].start_sec - 17.872).abs() < 1e-3);
        assert!((lines[0].words[0].dur_sec - 0.175).abs() < 1e-3);
        assert!((lines[0].words[1].start_sec - (17.872 + 0.175)).abs() < 1e-3);
        assert!((lines[0].words[1].dur_sec - 0.161).abs() < 1e-3);
        assert!((lines[0].words[2].start_sec - (17.872 + 0.336)).abs() < 1e-3);
    }

    #[test]
    fn extracts_bright_accent_from_dark_cover() {
        // Dark terracotta red BGRA buffer (B=20, G=36, R=92)
        let mut pixels = Vec::with_capacity(4 * 16);
        for _ in 0..16 {
            pixels.extend_from_slice(&[20, 36, 92, 255]);
        }
        let bmp = IconBitmap {
            width: 4,
            height: 4,
            pixels,
        };
        let [r, g, b] = compute_bgra_accent(&bmp);
        assert!(r > g && g >= b);
        let max_ch = r.max(g).max(b);
        assert!(max_ch >= 170, "expected brightened accent, got [{r},{g},{b}]");
    }
}
