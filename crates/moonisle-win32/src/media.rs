use crate::icons::IconBitmap;
use crate::lyrics::{self, LyricLine};
use crate::util::to_wide;
use crate::wallpapers::extract_wallpaper_thumb_bgra;
use crate::winhttp::http_get_bytes;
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
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Media::MediaPlaybackType;
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
use windows::Win32::Globalization::{MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::ProcessStatus::{
    EnumProcessModulesEx, GetModuleBaseNameW, LIST_MODULES_64BIT,
};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE,
    VK_MEDIA_PREV_TRACK,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId};

const BODIAN_LOG_DIR: &str = r"cn.wenyu.bodian\bodian_pc\bdlog";
const BODIAN_LOG_TAIL: u64 = 8 * 1024 * 1024;
const BODIAN_LOG_GAP: u64 = 4 * 1024 * 1024;
const BODIAN_INFO_PREFIX: &str = "歌曲的完整参数信息:{";
const BODIAN_TITLE: &str = "波点音乐";
const BODIAN_START_LATENCY_SEC: f64 = 0.35;
const MP_NOPTS_BITS: u64 = 0xc3e0_0000_0000_0000;
const BODIAN_FALLBACK_SINGLETON_RVA: usize = 0xA180;
const BODIAN_FALLBACK_LIST_HEAD_OFF: usize = 0x98;
const BODIAN_FALLBACK_MPCTX_OFF: usize = 0x48;

fn decode_mpv_time_pos(
    init_flag: u8,
    demuxer: u64,
    play_dir: i32,
    pts: f64,
    fallback_pts: f64,
    dur_sec: f64,
) -> Option<f64> {
    if init_flag == 0 || demuxer <= 0x10000 || (play_dir != 1 && play_dir != -1) {
        return None;
    }
    let pos = if pts.to_bits() != MP_NOPTS_BITS {
        (play_dir as f64) * pts
    } else if fallback_pts.to_bits() != MP_NOPTS_BITS {
        fallback_pts
    } else {
        return None;
    };
    if pos.is_finite() && pos >= 0.0 && (dur_sec <= 0.0 || pos <= dur_sec + 5.0) {
        Some(pos)
    } else {
        None
    }
}

struct BodianMpvReader {
    pid: u32,
    hproc: Option<HANDLE>,
    mk_base: usize,
    singleton_rva: usize,
    list_head_off: usize,
    mpctx_off: usize,
    last_attach_try: Option<Instant>,
}

impl Default for BodianMpvReader {
    fn default() -> Self {
        Self {
            pid: 0,
            hproc: None,
            mk_base: 0,
            singleton_rva: BODIAN_FALLBACK_SINGLETON_RVA,
            list_head_off: BODIAN_FALLBACK_LIST_HEAD_OFF,
            mpctx_off: BODIAN_FALLBACK_MPCTX_OFF,
            last_attach_try: None,
        }
    }
}

impl Drop for BodianMpvReader {
    fn drop(&mut self) {
        self.close();
    }
}

impl BodianMpvReader {
    fn close(&mut self) {
        if let Some(h) = self.hproc.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        self.pid = 0;
        self.mk_base = 0;
    }

    fn read_bytes(hproc: HANDLE, addr: usize, buf: &mut [u8]) -> bool {
        if addr < 0x10000 || buf.is_empty() {
            return false;
        }
        let mut read = 0usize;
        unsafe {
            ReadProcessMemory(
                hproc,
                addr as *const std::ffi::c_void,
                buf.as_mut_ptr() as *mut std::ffi::c_void,
                buf.len(),
                Some(&mut read),
            )
            .is_ok()
                && read == buf.len()
        }
    }

    fn read_u64(hproc: HANDLE, addr: usize) -> Option<u64> {
        let mut b = [0u8; 8];
        Self::read_bytes(hproc, addr, &mut b).then(|| u64::from_le_bytes(b))
    }

    fn read_u32(hproc: HANDLE, addr: usize) -> Option<u32> {
        let mut b = [0u8; 4];
        Self::read_bytes(hproc, addr, &mut b).then(|| u32::from_le_bytes(b))
    }

    fn read_u16(hproc: HANDLE, addr: usize) -> Option<u16> {
        let mut b = [0u8; 2];
        Self::read_bytes(hproc, addr, &mut b).then(|| u16::from_le_bytes(b))
    }

    fn read_u8(hproc: HANDLE, addr: usize) -> Option<u8> {
        let mut b = [0u8; 1];
        Self::read_bytes(hproc, addr, &mut b).then_some(b[0])
    }

    fn read_i32(hproc: HANDLE, addr: usize) -> Option<i32> {
        let mut b = [0u8; 4];
        Self::read_bytes(hproc, addr, &mut b).then(|| i32::from_le_bytes(b))
    }

    fn read_f64(hproc: HANDLE, addr: usize) -> Option<f64> {
        let mut b = [0u8; 8];
        Self::read_bytes(hproc, addr, &mut b).then(|| f64::from_le_bytes(b))
    }

    fn read_cstr(hproc: HANDLE, addr: usize, max_len: usize) -> Option<String> {
        let mut buf = vec![0u8; max_len];
        if !Self::read_bytes(hproc, addr, &mut buf) {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8(buf[..end].to_vec()).ok()
    }

    fn find_export_rva(hproc: HANDLE, base: usize, target: &str) -> Option<usize> {
        let mut dos = [0u8; 64];
        if !Self::read_bytes(hproc, base, &mut dos) || &dos[0..2] != b"MZ" {
            return None;
        }
        let e_lfanew = u32::from_le_bytes(dos[0x3C..0x40].try_into().ok()?) as usize;
        let mut pe = [0u8; 0x90];
        if !Self::read_bytes(hproc, base + e_lfanew, &mut pe) || &pe[0..4] != b"PE\0\0" {
            return None;
        }
        let magic = u16::from_le_bytes(pe[0x18..0x1A].try_into().ok()?);
        if magic != 0x020B {
            return None;
        }
        let exp_rva = u32::from_le_bytes(pe[0x88..0x8C].try_into().ok()?) as usize;
        if exp_rva == 0 {
            return None;
        }
        let num_names = Self::read_u32(hproc, base + exp_rva + 0x18)? as usize;
        if num_names == 0 || num_names > 4096 {
            return None;
        }
        let addr_funcs = base + Self::read_u32(hproc, base + exp_rva + 0x1C)? as usize;
        let addr_names = base + Self::read_u32(hproc, base + exp_rva + 0x20)? as usize;
        let addr_ords = base + Self::read_u32(hproc, base + exp_rva + 0x24)? as usize;
        for i in 0..num_names {
            let name_rva = Self::read_u32(hproc, addr_names + i * 4)? as usize;
            if let Some(name) = Self::read_cstr(hproc, base + name_rva, target.len() + 1) {
                if name == target {
                    let ord = Self::read_u16(hproc, addr_ords + i * 2)? as usize;
                    let fn_rva = Self::read_u32(hproc, addr_funcs + ord * 4)? as usize;
                    return Some(fn_rva);
                }
            }
        }
        None
    }

    fn attach(&mut self, pid: u32) -> bool {
        if self.pid == pid && self.hproc.is_some() && self.mk_base != 0 {
            return true;
        }
        if let Some(last) = self.last_attach_try {
            if self.pid == pid && last.elapsed() < std::time::Duration::from_secs(2) {
                return false;
            }
        }
        self.close();
        self.pid = pid;
        self.last_attach_try = Some(Instant::now());

        let Ok(hproc) = (unsafe {
            OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, false, pid)
        }) else {
            return false;
        };

        let mut mods = [HMODULE::default(); 512];
        let mut needed = 0u32;
        let ok = unsafe {
            EnumProcessModulesEx(
                hproc,
                mods.as_mut_ptr(),
                (mods.len() * std::mem::size_of::<HMODULE>()) as u32,
                &mut needed,
                LIST_MODULES_64BIT,
            )
            .is_ok()
        };
        if !ok {
            unsafe {
                let _ = CloseHandle(hproc);
            }
            return false;
        }
        let count = (needed as usize / std::mem::size_of::<HMODULE>()).min(mods.len());
        let mut mk_base = 0usize;
        let mut mpv_base = 0usize;
        let mut name_buf = [0u16; 260];
        for &m in &mods[..count] {
            let len = unsafe { GetModuleBaseNameW(hproc, Some(m), &mut name_buf) } as usize;
            if len == 0 {
                continue;
            }
            let name = String::from_utf16_lossy(&name_buf[..len]).to_ascii_lowercase();
            if name == "media_kit_native_event_loop.dll" {
                mk_base = m.0 as usize;
            } else if name == "libmpv-2.dll" {
                mpv_base = m.0 as usize;
            }
            if mk_base != 0 && mpv_base != 0 {
                break;
            }
        }
        if mk_base == 0 {
            unsafe {
                let _ = CloseHandle(hproc);
            }
            return false;
        }

        let mut singleton_rva = BODIAN_FALLBACK_SINGLETON_RVA;
        let mut list_head_off = BODIAN_FALLBACK_LIST_HEAD_OFF;
        if let Some(init_rva) =
            Self::find_export_rva(hproc, mk_base, "MediaKitEventLoopHandlerInitialize")
        {
            let mut init_code = [0u8; 0x80];
            if Self::read_bytes(hproc, mk_base + init_rva, &mut init_code) {
                for i in 0..init_code.len().saturating_sub(5) {
                    if init_code[i] == 0xE8 {
                        let rel = i32::from_le_bytes(
                            init_code[i + 1..i + 5].try_into().unwrap_or([0; 4]),
                        );
                        let target = (init_rva + i + 5).wrapping_add(rel as isize as usize);
                        let mut gi_code = [0u8; 0x40];
                        if Self::read_bytes(hproc, mk_base + target, &mut gi_code) {
                            for j in 0..gi_code.len().saturating_sub(7) {
                                if gi_code[j..j + 3] == [0x48, 0x8D, 0x05] {
                                    let disp = i32::from_le_bytes(
                                        gi_code[j + 3..j + 7].try_into().unwrap_or([0; 4]),
                                    );
                                    let rva = (target + j + 7).wrapping_add(disp as isize as usize);
                                    if rva > 0x1000 && rva < 0x100_0000 {
                                        singleton_rva = rva;
                                        break;
                                    }
                                }
                            }
                        }
                        break;
                    }
                }
                for i in 0..init_code.len().saturating_sub(7) {
                    if init_code[i..i + 3] == [0x49, 0x8B, 0xBE] {
                        let disp = u32::from_le_bytes(
                            init_code[i + 3..i + 7].try_into().unwrap_or([0; 4]),
                        ) as usize;
                        if disp >= 0x20 && disp <= 0x400 {
                            list_head_off = disp;
                            break;
                        }
                    }
                }
            }
        }

        let mut mpctx_off = BODIAN_FALLBACK_MPCTX_OFF;
        if mpv_base != 0 {
            if let Some(get_prop_rva) = Self::find_export_rva(hproc, mpv_base, "mpv_get_property") {
                let mut gp_code = [0u8; 0x40];
                if Self::read_bytes(hproc, mpv_base + get_prop_rva, &mut gp_code) {
                    for i in 0..gp_code.len().saturating_sub(4) {
                        if gp_code[i..i + 3] == [0x48, 0x8B, 0x41] {
                            let disp = gp_code[i + 3] as usize;
                            if disp >= 0x10 && disp <= 0x100 {
                                mpctx_off = disp;
                                break;
                            }
                        }
                    }
                }
            }
        }

        self.hproc = Some(hproc);
        self.mk_base = mk_base;
        self.singleton_rva = singleton_rva;
        self.list_head_off = list_head_off;
        self.mpctx_off = mpctx_off;
        true
    }

    fn read_time_pos(&mut self, pid: u32, dur_sec: f64) -> Option<f64> {
        if !self.attach(pid) {
            return None;
        }
        let hproc = self.hproc?;
        let handler = self.mk_base + self.singleton_rva;
        let Some(head) = Self::read_u64(hproc, handler + self.list_head_off) else {
            self.close();
            return None;
        };
        if head < 0x10000 {
            return None;
        }
        let mut node = Self::read_u64(hproc, head as usize)?;
        for _ in 0..16 {
            if node < 0x10000 || node == head {
                break;
            }
            let mpv_handle = Self::read_u64(hproc, node as usize + 0x10).unwrap_or(0) as usize;
            if mpv_handle > 0x10000 {
                let mpctx = Self::read_u64(hproc, mpv_handle + self.mpctx_off).unwrap_or(0) as usize;
                if mpctx > 0x10000 {
                    let init_flag = Self::read_u8(hproc, mpctx + 0x140).unwrap_or(0);
                    let demuxer = Self::read_u64(hproc, mpctx + 0x180).unwrap_or(0);
                    let play_dir = Self::read_i32(hproc, mpctx + 0x28c).unwrap_or(0);
                    let pts = Self::read_f64(hproc, mpctx + 0x328)
                        .unwrap_or(f64::from_bits(MP_NOPTS_BITS));
                    let fallback_pts = Self::read_f64(hproc, mpctx + 0x318)
                        .unwrap_or(f64::from_bits(MP_NOPTS_BITS));
                    if let Some(pos) =
                        decode_mpv_time_pos(init_flag, demuxer, play_dir, pts, fallback_pts, dur_sec)
                    {
                        return Some(pos);
                    }
                }
            }
            node = Self::read_u64(hproc, node as usize).unwrap_or(0);
        }
        None
    }
}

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
    pid: Option<u32>,
    mpv_reader: BodianMpvReader,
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
        self.pid = bodian_window_pid();
        self.running = self.pid.is_some();
        if !self.running {
            self.mpv_reader.close();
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

    fn position(&mut self, now: NaiveDateTime) -> f64 {
        let dur_sec = self.song.as_ref().map(|s| s.dur_sec).unwrap_or(0.0);
        if let Some(pid) = self.pid {
            if let Some(live) = self.mpv_reader.read_time_pos(pid, dur_sec) {
                let clamped = if dur_sec > 0.0 {
                    live.clamp(0.0, dur_sec)
                } else {
                    live.max(0.0)
                };
                self.played_secs = clamped + BODIAN_START_LATENCY_SEC;
                self.play_started = self.playing.then_some(now);
                return clamped;
            }
        }
        let mut pos = self.played_secs;
        if self.playing {
            if let Some(start) = self.play_started {
                let delta = (now - start).num_milliseconds().max(0) as f64 / 1000.0;
                pos += delta;
            }
        }
        pos = (pos - BODIAN_START_LATENCY_SEC).max(0.0);
        if dur_sec > 0.0 {
            pos = pos.min(dur_sec);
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
    cover_fallback_key: String,
    cover_fallback_url: Option<String>,
    cover_fallback_tx: Sender<(String, Option<String>)>,
    cover_fallback_rx: Receiver<(String, Option<String>)>,
    lyric_offset_ms: Arc<AtomicI32>,
}

impl MediaMonitor {
    pub fn new() -> Self {
        Self::with_offset(Arc::new(AtomicI32::new(0)))
    }

    pub fn with_offset(lyric_offset_ms: Arc<AtomicI32>) -> Self {
        let (lyric_tx, lyric_rx) = unbounded();
        let (cover_fallback_tx, cover_fallback_rx) = unbounded();
        Self {
            bodian: BodianMonitor::default(),
            last_source: SourceKind::None,
            smtc_anchor: None,
            lyric_key: String::new(),
            lyric_lines: Arc::new(Vec::new()),
            lyric_tx,
            lyric_rx,
            cover_fallback_key: String::new(),
            cover_fallback_url: None,
            cover_fallback_tx,
            cover_fallback_rx,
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
            let now = Local::now().naive_local();
            let pos_sec = self.bodian.position(now);
            if let Some(song) = &self.bodian.song {
                if !song.id.is_empty() {
                    rid = Some(song.id.clone());
                }
                MediaState {
                    active: !song.title.is_empty(),
                    playing: self.bodian.playing,
                    title: song.title.clone(),
                    artist: song.artist.clone(),
                    album: String::new(),
                    app_name: BODIAN_TITLE.into(),
                    source_id: "bodian_pc.exe".into(),
                    pos_sec,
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
        while let Ok((key, url)) = self.cover_fallback_rx.try_recv() {
            if key == self.cover_fallback_key {
                self.cover_fallback_url = url;
            }
        }

        let is_video = is_obvious_video(&state.source_id, &state.title, &state.album);
        let lyric_key = if state.active && !state.title.is_empty() {
            if self.last_source == SourceKind::Smtc {
                let smtc_key = format!("smtc:{}|{}", state.title, state.artist);
                state.pos_sec =
                    self.smooth_smtc_pos(state.pos_sec, state.playing, state.dur_sec, &smtc_key);
            }
            if is_video {
                String::new()
            } else if let Some(r) = &rid {
                format!("rid:{r}")
            } else {
                format!("smtc:{}|{}|{}", state.source_id, state.title, state.artist)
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
                let source_id = state.source_id.clone();
                let dur = state.dur_sec;
                let tx = self.lyric_tx.clone();
                let key = lyric_key.clone();
                let rid_owned = rid.clone();
                std::thread::Builder::new()
                    .name("moonisle-lyric".into())
                    .spawn(move || {
                        let lines = lyrics::fetch_lyrics_multi(
                            &source_id,
                            rid_owned.as_deref(),
                            &title,
                            &artist,
                            dur,
                        );
                        let _ = tx.send((key, Arc::new(lines)));
                    })
                    .ok();
            }
        }

        // Cover fallback: if SMTC session provides no cover thumbnail for music, search online once per track.
        if state.active && !is_video && state.cover_url.is_empty() && !state.artist.is_empty() {
            let ckey = format!("{}|{}", state.title, state.artist);
            if ckey != self.cover_fallback_key {
                self.cover_fallback_key = ckey.clone();
                self.cover_fallback_url = None;
                let title = state.title.clone();
                let artist = state.artist.clone();
                let dur = state.dur_sec;
                let tx = self.cover_fallback_tx.clone();
                std::thread::Builder::new()
                    .name("moonisle-cover-find".into())
                    .spawn(move || {
                        let found = lyrics::search_cover_url(&title, &artist, dur);
                        let _ = tx.send((ckey, found));
                    })
                    .ok();
            }
            if let Some(ref url) = self.cover_fallback_url {
                state.cover_url = url.clone();
            }
        } else if !state.cover_url.is_empty() {
            self.cover_fallback_key.clear();
            self.cover_fallback_url = None;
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
    if url.is_empty() {
        return None;
    }
    if let Some(local_path) = url.strip_prefix("file://") {
        let sharp = extract_wallpaper_thumb_bgra(local_path, 160, 160)?;
        let luma = compute_bgra_luma(&sharp);
        let accent = compute_bgra_accent(&sharp);
        let blurred = box_blur_bgra(&sharp, 7, 3);
        return Some((sharp, blurred, luma, accent));
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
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

fn friendly_app_name(source_id: &str) -> String {
    let lower = source_id.to_ascii_lowercase();
    if lower.contains("cloudmusic") {
        "网易云音乐".into()
    } else if lower.contains("qqmusic") {
        "QQ 音乐".into()
    } else if lower.contains("kugou") {
        "酷狗音乐".into()
    } else if lower.contains("kwmusic") {
        "酷我音乐".into()
    } else if lower.contains("sodamusic") || source_id.contains("汽水音乐") {
        "汽水音乐".into()
    } else if lower.contains("bodian") {
        BODIAN_TITLE.into()
    } else if lower.contains("spotify") {
        "Spotify".into()
    } else if lower.contains("applemusic") {
        "Apple Music".into()
    } else if lower.contains("lx-music") {
        "洛雪音乐".into()
    } else if lower.contains("msedge") {
        "Edge".into()
    } else if lower.contains("chrome") {
        "Chrome".into()
    } else if lower.contains("firefox") {
        "Firefox".into()
    } else {
        source_id.to_string()
    }
}

fn is_obvious_video(source_id: &str, title: &str, album: &str) -> bool {
    let t = title.to_lowercase();
    if [" - 抖音", " - youtube", "_哔哩哔哩_bilibili", " - 哔哩哔哩"]
        .iter()
        .any(|s| t.ends_with(s))
    {
        return true;
    }
    let s = source_id.to_ascii_lowercase();
    if ["chrome", "msedge", "firefox", "brave", "opera", "vivaldi"]
        .iter()
        .any(|b| s.contains(b))
    {
        let a = album.trim().to_lowercase();
        if ["youtube", "bilibili", "抖音", "哔哩哔哩"].contains(&a.as_str()) {
            return true;
        }
    }
    false
}

fn save_smtc_thumbnail(
    props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
    key: &str,
) -> Option<String> {
    let thumb = props.Thumbnail().ok()?;
    let stream = thumb.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > 6 * 1024 * 1024 {
        return None;
    }
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let loaded = reader.LoadAsync(size as u32).ok()?.join().ok()?;
    if loaded != size as u32 {
        return None;
    }
    let mut bytes = vec![0u8; loaded as usize];
    reader.ReadBytes(&mut bytes).ok()?;

    let ext = if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        "png"
    } else if bytes.len() > 12 && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        "jpg"
    };
    let hash = key.bytes().fold(14695981039346656037u64, |h, b| {
        (h ^ b as u64).wrapping_mul(1099511628211)
    });
    let dir = std::env::temp_dir().join("moonisle-cover-cache");
    let _ = fs::create_dir_all(&dir);
    let path = dir.join(format!("smtc-{hash:016x}.{ext}"));
    if !path.exists() {
        fs::write(&path, &bytes).ok()?;
    }
    Some(format!("file://{}", path.to_string_lossy()))
}

fn query_smtc_state() -> MediaState {
    let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
        return MediaState::default();
    };
    let Ok(mgr) = op.join() else {
        return MediaState::default();
    };
    // Prefer a playing music session across all registered SMTC sessions (multi-platform adaptation).
    let mut best: Option<(u8, MediaState)> = None;
    if let Ok(sessions) = mgr.GetSessions() {
        if let Ok(count) = sessions.Size() {
            for i in 0..count {
                if let Ok(sess) = sessions.GetAt(i) {
                    let st = read_smtc_state(&sess);
                    if !st.active {
                        continue;
                    }
                    let is_vid = is_obvious_video(&st.source_id, &st.title, &st.album);
                    let score = match (st.playing, !is_vid) {
                        (true, true) => 4,
                        (true, false) => 3,
                        (false, true) => 2,
                        (false, false) => 1,
                    };
                    if best.as_ref().is_none_or(|(bs, _)| score > *bs) {
                        best = Some((score, st));
                    }
                    if score == 4 {
                        break;
                    }
                }
            }
        }
    }
    if let Some((_, st)) = best {
        return st;
    }
    let Ok(session) = mgr.GetCurrentSession() else {
        return MediaState::default();
    };
    read_smtc_state(&session)
}

fn read_smtc_state(session: &GlobalSystemMediaTransportControlsSession) -> MediaState {
    let source_id = session
        .SourceAppUserModelId()
        .map(|s| s.to_string())
        .unwrap_or_default();
    let app_name = friendly_app_name(&source_id);
    let playback_info = session.GetPlaybackInfo().ok();
    let playing = playback_info
        .as_ref()
        .and_then(|p| p.PlaybackStatus().ok())
        .map(|s| s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
        .unwrap_or(false);
    let is_video_type = playback_info
        .as_ref()
        .and_then(|p| p.PlaybackType().ok())
        .and_then(|r| r.Value().ok())
        .is_some_and(|t| t == MediaPlaybackType::Video);

    let props = session
        .TryGetMediaPropertiesAsync()
        .ok()
        .and_then(|o| o.join().ok());
    let (title, mut artist, mut album) = props
        .as_ref()
        .map(|p| {
            (
                p.Title().map(|s| s.to_string()).unwrap_or_default(),
                p.Artist().map(|s| s.to_string()).unwrap_or_default(),
                p.AlbumTitle().map(|s| s.to_string()).unwrap_or_default(),
            )
        })
        .unwrap_or_default();

    // Apple Music Windows combines "Artist — Album" inside the Artist field.
    if source_id.to_ascii_lowercase().contains("applemusic") {
        if let Some((singer, record)) = artist.split_once(" — ") {
            let (singer, record) = (singer.trim().to_string(), record.trim().to_string());
            if !singer.is_empty() && !record.is_empty() && (album.trim().is_empty() || record == album.trim()) {
                artist = singer;
                if album.trim().is_empty() {
                    album = record;
                }
            }
        }
    }

    let (mut pos_sec, dur_sec) = session
        .GetTimelineProperties()
        .ok()
        .map(|tl| {
            let mut pos = tl
                .Position()
                .map(|d| d.Duration as f64 / 10_000_000.0)
                .unwrap_or(0.0);
            if playing {
                if let Ok(last_up) = tl.LastUpdatedTime() {
                    let ft = unsafe { GetSystemTimeAsFileTime() };
                    let now_ft = ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64;
                    let lag = (now_ft - last_up.UniversalTime) as f64 / 10_000_000.0;
                    if (0.0..86_400.0).contains(&lag) {
                        pos += lag;
                    }
                }
            }
            let end = tl
                .EndTime()
                .map(|d| d.Duration as f64 / 10_000_000.0)
                .unwrap_or(0.0);
            (pos.max(0.0), end.max(0.0))
        })
        .unwrap_or((0.0, 0.0));
    if dur_sec > 0.0 {
        pos_sec = pos_sec.min(dur_sec);
    }

    let active = !title.is_empty() || playing;
    let cover_url = if active && !is_video_type && !title.is_empty() {
        props
            .as_ref()
            .and_then(|p| save_smtc_thumbnail(p, &format!("{source_id}|{title}|{artist}")))
            .unwrap_or_default()
    } else {
        String::new()
    };

    MediaState {
        active,
        playing,
        title,
        artist,
        album,
        app_name,
        source_id,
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
        cover_url,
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

fn bodian_window_pid() -> Option<u32> {
    let class = to_wide("BODIAN_FLUTTER_WIN32_WINDOW");
    let title = to_wide(BODIAN_TITLE);
    unsafe {
        let hwnd = FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null())
            .or_else(|_| FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())))
            .ok()?;
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn decode_mpv_time_pos_validates_fields_and_fallbacks() {
        let nopts = f64::from_bits(MP_NOPTS_BITS);
        assert_eq!(
            decode_mpv_time_pos(1, 0x20000, 1, 42.5, 10.0, 200.0),
            Some(42.5)
        );
        assert_eq!(
            decode_mpv_time_pos(1, 0x20000, 1, nopts, 15.25, 200.0),
            Some(15.25)
        );
        assert_eq!(decode_mpv_time_pos(1, 0x20000, 1, nopts, nopts, 200.0), None);
        assert_eq!(decode_mpv_time_pos(0, 0x20000, 1, 12.0, 0.0, 200.0), None);
        assert_eq!(decode_mpv_time_pos(1, 0x100, 1, 12.0, 0.0, 200.0), None);
        assert_eq!(decode_mpv_time_pos(1, 0x20000, 0, 12.0, 0.0, 200.0), None);
        assert_eq!(decode_mpv_time_pos(1, 0x20000, 1, 250.0, 0.0, 200.0), None);
    }
}
