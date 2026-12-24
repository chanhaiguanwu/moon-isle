use crate::winhttp::http_get_with_headers;
use moonisle_core::state::LyricWordSpan;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

const NEGATIVE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const BODIAN_LYRIC_DIR: &str = r"cn.wenyu.bodian\bodian_pc\cache\lyric";
const BODIAN_LYRIC_KEY: [u32; 12] = [
    0x42, 0x44, 0x31, 0x42, 0x59, 0x44, 0x48, 0x37, 0x39, 0x6E, 0x58, 0x5A,
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LyricLine {
    pub start: f64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<LyricWordSpan>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FetchErr {
    NotFound,
    Network,
}

fn cache_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("MoonIsle")
        .join("lyrics")
}

fn cache_key(source_tag: &str, title: &str, artist: &str, duration: f64) -> PathBuf {
    let raw = format!(
        "{}|{}|{}|{:.0}",
        source_tag.to_ascii_lowercase(),
        normalize_key(title),
        normalize_key(artist),
        duration
    );
    let hash = raw.bytes().fold(14695981039346656037u64, |h, b| {
        (h ^ b as u64).wrapping_mul(1099511628211)
    });
    cache_dir().join(format!("{hash:016x}.json"))
}

fn read_cache(path: &PathBuf) -> Option<Vec<LyricLine>> {
    let raw = fs::read_to_string(path).ok()?;
    let lines: Vec<LyricLine> = serde_json::from_str(&raw).ok()?;
    (!lines.is_empty()).then_some(lines)
}

fn write_cache(path: &PathBuf, lines: &[LyricLine]) {
    if lines.is_empty() {
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string(lines) {
        let _ = fs::write(path, json);
    }
}

fn is_negative_cached(path: &PathBuf) -> bool {
    let neg = path.with_extension("none");
    fs::metadata(&neg)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < NEGATIVE_TTL)
}

fn write_negative_cache(path: &PathBuf) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(path.with_extension("none"), b"");
}

pub fn normalize_key(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect()
}

pub fn artist_set(artist: &str) -> Vec<String> {
    let mut parts: Vec<String> = artist
        .split(['/', '、', ',', '，', '&', ';', '；'])
        .map(normalize_key)
        .filter(|s| !s.is_empty())
        .collect();
    parts.sort();
    parts.dedup();
    parts
}

pub fn split_title_artist(title: &str) -> Option<(String, String)> {
    for sep in [" - ", " – ", " — "] {
        if title.matches(sep).count() != 1 {
            continue;
        }
        let (left, right) = title.split_once(sep)?;
        let (left, right) = (left.trim(), right.trim());
        if !left.is_empty() && !right.is_empty() {
            return Some((left.to_string(), right.to_string()));
        }
    }
    None
}

fn strip_enclosing_tag<'a>(s: &'a str, open: char, close: char) -> Option<&'a str> {
    let rest = s.strip_prefix(open)?;
    let end = rest.find(close)?;
    Some(rest[end + close.len_utf8()..].trim_start())
}

pub fn bare_title(title: &str) -> String {
    let mut text = title.trim().to_string();
    loop {
        let mut next = text.as_str();
        while let Some(r) = strip_enclosing_tag(next, '【', '】')
            .or_else(|| strip_enclosing_tag(next, '[', ']'))
        {
            next = r;
        }
        let mut out = next.trim_end();
        for (open, close) in [('(', ')'), ('（', '）'), ('[', ']'), ('【', '】')] {
            if let Some(without_end) = out.strip_suffix(close) {
                if let Some(pos) = without_end.rfind(open) {
                    out = without_end[..pos].trim_end();
                }
            }
        }
        let out_owned = out.trim().to_string();
        if out_owned == text || out_owned.is_empty() {
            return text;
        }
        text = out_owned;
    }
}

pub fn clean_title(track: &str) -> String {
    let mut s = track.trim().to_string();
    for marker in [
        "(official music video)",
        "(official video)",
        "(official audio)",
        "(lyric video)",
        "(lyrics)",
        "[official music video]",
        "[official video]",
        "[official audio]",
        "[lyrics]",
        "（official music video）",
        "（official video）",
        "【lyrics】",
    ] {
        let lower = s.to_ascii_lowercase();
        if let Some(idx) = lower.find(marker) {
            let end = idx + marker.len();
            if end <= s.len() && s.is_char_boundary(idx) && s.is_char_boundary(end) {
                s.replace_range(idx..end, " ");
            }
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn split_feature(text: &str) -> (&str, &str) {
    let lower = text.to_ascii_lowercase();
    for marker in ["featuring ", "feat. ", "feat ", "ft. ", "ft "] {
        if let Some(pos) = lower.find(marker) {
            let valid_boundary = pos == 0
                || !text[..pos]
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            if valid_boundary && text.is_char_boundary(pos) && text.is_char_boundary(pos + marker.len()) {
                let lead = text[..pos].trim_end_matches([' ', '(', '（', '[']);
                let rest = &text[pos + marker.len()..];
                let end = rest
                    .find(|c| matches!(c, ')' | '）' | ']'))
                    .unwrap_or(rest.len());
                return (lead, rest[..end].trim());
            }
        }
    }
    (text.trim(), "")
}

pub fn song_identity(title: &str, artist: &str) -> (String, Vec<String>) {
    let cleaned = clean_title(title);
    let (base_title, guests) = split_feature(&cleaned);
    let (lead, featured) = split_feature(artist);
    let artists = if artist.trim().is_empty() && guests.is_empty() {
        Vec::new()
    } else {
        artist_set(&format!("{lead}/{featured}/{guests}"))
    };
    (normalize_key(base_title), artists)
}

pub fn credit_match(
    played: &(String, Vec<String>),
    track: &str,
    candidate: &(String, Vec<String>),
    lead_only: bool,
) -> bool {
    if played.0.is_empty() || played.0 != candidate.0 {
        return false;
    }
    if played.1.is_empty() {
        return false;
    }
    if !lead_only {
        return played.1 == candidate.1;
    }
    played.1.len() == 1
        && split_feature(&clean_title(track)).1.is_empty()
        && candidate.1.contains(&played.1[0])
}

pub fn is_credit(text: &str) -> bool {
    let t = text.trim();
    const PREFIXES: &[&str] = &[
        "作词", "作曲", "编曲", "词", "曲", "演唱", "原唱", "制作人", "监制", "混音", "母带",
        "和声", "吉他", "贝斯", "鼓", "弦乐", "录音", "出品", "发行", "OP", "SP", "Lyricist",
        "Lyrics", "Lyric", "Composer", "Arranger", "Producer",
    ];
    PREFIXES.iter().any(|p| {
        t.strip_prefix(p).is_some_and(|rest| {
            let r = rest.trim_start();
            r.starts_with(':') || r.starts_with('：')
        })
    })
}

fn is_native_script(c: char) -> bool {
    matches!(
        c,
        '\u{AC00}'..='\u{D7A3}'
            | '\u{1100}'..='\u{11FF}'
            | '\u{3130}'..='\u{318F}'
            | '\u{3040}'..='\u{30FF}'
    )
}

pub fn is_romanized(track: &str, lines: &[LyricLine]) -> bool {
    if !track.chars().any(is_native_script) {
        return false;
    }
    let (mut native, mut latin) = (0usize, 0usize);
    for l in lines.iter().filter(|l| !is_credit(&l.text)) {
        for c in l.text.chars() {
            if is_native_script(c) {
                native += 1;
            } else if c.is_ascii_alphabetic() {
                latin += 1;
            }
        }
    }
    latin >= 40 && native * 20 < native + latin
}

pub fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    let mut offset_sec: f64 = 0.0;
    let mut kuwo_key: Option<(i64, i64)> = None;

    for raw in text.lines() {
        let raw = raw.trim_start_matches('\u{feff}').trim_end_matches('\r').trim();
        if raw.is_empty() {
            continue;
        }
        if let Some(rest) = raw
            .strip_prefix("[kuwo:")
            .or_else(|| raw.strip_prefix("[KUWO:"))
        {
            if let Some(end) = rest.find(']') {
                if let Ok(k) = i64::from_str_radix(rest[..end].trim(), 8) {
                    let (k1, k2) = (k / 10, k % 10);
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
                    if ms.abs() <= 60_000.0 {
                        offset_sec = ms / 1000.0;
                    }
                }
            }
            continue;
        }
        // YRC / KRC line format: [start_ms,dur_ms](word_start,word_dur,0)text OR <rel_ms,dur_ms,0>text
        if let Some(line) = parse_yrc_or_krc_line(raw) {
            lines.push(line);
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
        let rel_words = parse_kuwo_word_spans(rest, kuwo_key);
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
    lines.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    lines
}

fn parse_yrc_or_krc_line(raw: &str) -> Option<LyricLine> {
    let rest = raw.strip_prefix('[')?;
    let end = rest.find(']')?;
    let (a_s, b_s) = rest[..end].split_once(',')?;
    if a_s.contains(':') || b_s.contains(':') {
        return None;
    }
    let start_ms: u64 = a_s.trim().parse().ok()?;
    let _dur_ms: u64 = b_s.trim().parse().ok()?;
    let body = &rest[end + 1..];

    let mut words = Vec::new();
    let mut text = String::new();
    let mut cursor = body;
    // Try NetEase YRC `(start_ms,dur_ms,0)word`
    if body.contains('(') && body.contains(')') && body.contains(',') {
        while let Some(open) = cursor.find('(') {
            let after_open = &cursor[open + 1..];
            let Some(close) = after_open.find(')') else {
                break;
            };
            let tag = &after_open[..close];
            let after_close = &after_open[close + 1..];
            let next_open = after_close.find('(').unwrap_or(after_close.len());
            let wtext = &after_close[..next_open];
            cursor = &after_close[next_open..];
            let mut it = tag.split(',');
            if let (Some(ws), Some(wd)) = (
                it.next().and_then(|s| s.trim().parse::<u64>().ok()),
                it.next().and_then(|s| s.trim().parse::<u64>().ok()),
            ) {
                if !wtext.is_empty() {
                    text.push_str(wtext);
                    words.push(LyricWordSpan {
                        text: wtext.to_string(),
                        start_sec: ws as f64 / 1000.0,
                        dur_sec: (wd as f64 / 1000.0).clamp(0.04, 15.0),
                    });
                }
            }
        }
    } else if body.contains('<') && body.contains('>') {
        // KRC `<rel_ms,dur_ms,0>word`
        while let Some(open) = cursor.find('<') {
            let after_open = &cursor[open + 1..];
            let Some(close) = after_open.find('>') else {
                break;
            };
            let tag = &after_open[..close];
            let after_close = &after_open[close + 1..];
            let next_open = after_close.find('<').unwrap_or(after_close.len());
            let wtext = &after_close[..next_open];
            cursor = &after_close[next_open..];
            let mut it = tag.split(',');
            if let (Some(rel), Some(wd)) = (
                it.next().and_then(|s| s.trim().parse::<u64>().ok()),
                it.next().and_then(|s| s.trim().parse::<u64>().ok()),
            ) {
                if !wtext.is_empty() {
                    text.push_str(wtext);
                    words.push(LyricWordSpan {
                        text: wtext.to_string(),
                        start_sec: (start_ms + rel) as f64 / 1000.0,
                        dur_sec: (wd as f64 / 1000.0).clamp(0.04, 15.0),
                    });
                }
            }
        }
    } else {
        text = body.trim().to_string();
    }

    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return None;
    }
    Some(LyricLine {
        start: start_ms as f64 / 1000.0,
        text: trimmed,
        words,
    })
}

fn parse_kuwo_word_spans(body: &str, kuwo_key: Option<(i64, i64)>) -> Vec<LyricWordSpan> {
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
            (
                (a + b) as f64 / (2.0 * k1 as f64),
                (a - b) as f64 / (2.0 * k2 as f64),
            )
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
    if !secs.is_finite() || !(0.0..60.0).contains(&secs) {
        return None;
    }
    let frac_val = if frac.trim().is_empty() {
        0.0
    } else {
        let digits: String = frac.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            0.0
        } else {
            digits.parse::<f64>().ok()? / 10f64.powi(digits.len() as i32)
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
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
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

fn read_bodian_cached_lyric(rid: &str) -> Option<String> {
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

fn fetch_bodian_remote(rid: &str, title: &str, artist: &str) -> Vec<LyricLine> {
    let payload = format!(
        "type=lyric&req=2&lrcx=1&rid={rid}&songname={}&artist={}&corp=kuwo&fromchannel=bodian",
        url_encode(title),
        url_encode(artist)
    );
    let url = format!(
        "http://mlyric.kuwo.cn/mobi.s?f=bodian&q={}",
        base64_encode(payload.as_bytes())
    );
    let Ok(body) = http_get_with_headers(&url, "", 6_000) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<Value>(&body) else {
        return Vec::new();
    };
    let content = json
        .pointer("/data/content")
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

fn has_body_timed(lines: &[LyricLine]) -> bool {
    lines
        .iter()
        .any(|l| !l.text.trim().is_empty() && !is_credit(&l.text))
}

fn pick_netease_candidates(items: &[Value], track: &str, artist: &str, duration: f64) -> Vec<u64> {
    let title_key = normalize_key(track);
    let identity = song_identity(track, artist);
    let mut matches = Vec::new();
    for lead_only in [false, true] {
        if !matches.is_empty() {
            break;
        }
        for item in items {
            let Some(id) = item.get("id").and_then(|v| v.as_u64()) else {
                continue;
            };
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or_default();
            let Some(artists) = item
                .get("artists")
                .or_else(|| item.get("ar"))
                .and_then(|v| v.as_array())
            else {
                continue;
            };
            let names = artists
                .iter()
                .filter_map(|a| a.get("name").and_then(|v| v.as_str()))
                .collect::<Vec<_>>()
                .join("、");
            if !credit_match(&identity, track, &song_identity(name, &names), lead_only) {
                continue;
            }
            let cand_dur = item
                .get("duration")
                .or_else(|| item.get("dt"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                / 1000.0;
            let diff = if duration > 0.0 && cand_dur > 0.0 {
                (cand_dur - duration).abs()
            } else {
                0.0
            };
            if duration > 0.0 && cand_dur > 0.0 && diff > (duration * 0.03).max(10.0) {
                continue;
            }
            let exact = normalize_key(name) == title_key;
            matches.push((id, !exact, diff));
        }
    }
    matches.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)));
    matches.into_iter().map(|(id, _, _)| id).take(3).collect()
}

fn fetch_netease(track: &str, artist: &str, duration: f64) -> Result<Vec<LyricLine>, FetchErr> {
    let headers = "Referer: https://music.163.com\r\nAccept: application/json\r\n";
    let cleaned = clean_title(track);
    let (qt, qa) = (split_feature(&cleaned).0, split_feature(artist).0);
    let mut candidates = Vec::new();
    for (i, query) in [format!("{qt} {qa}"), qt.to_string()].into_iter().enumerate() {
        let url = format!(
            "https://music.163.com/api/search/get/web?s={}&type=1&limit=20",
            url_encode(query.trim())
        );
        let Ok(body) = http_get_with_headers(&url, headers, 5_000) else {
            if i == 0 {
                return Err(FetchErr::Network);
            }
            break;
        };
        let Ok(v) = serde_json::from_str::<Value>(&body) else {
            break;
        };
        if v.get("code").and_then(|c| c.as_i64()) != Some(200) {
            if i == 0 {
                return Err(FetchErr::Network);
            }
            break;
        }
        let items = v
            .pointer("/result/songs")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        candidates = pick_netease_candidates(&items, track, artist, duration);
        if !candidates.is_empty() {
            break;
        }
    }
    let mut last_err = FetchErr::NotFound;
    for id in candidates {
        let url = format!("https://music.163.com/api/song/lyric?id={id}&lv=-1&kv=-1&tv=-1&yv=-1");
        let Ok(body) = http_get_with_headers(&url, headers, 5_000) else {
            last_err = FetchErr::Network;
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        if v.get("nolyric").and_then(|x| x.as_bool()) == Some(true)
            || v.get("uncollected").and_then(|x| x.as_bool()) == Some(true)
        {
            continue;
        }
        if let Some(yrc) = v.pointer("/yrc/lyric").and_then(|x| x.as_str()) {
            let parsed = parse_lrc(yrc);
            if has_body_timed(&parsed) {
                return Ok(parsed);
            }
        }
        if let Some(lrc) = v.pointer("/lrc/lyric").and_then(|x| x.as_str()) {
            let parsed = parse_lrc(lrc);
            if has_body_timed(&parsed) {
                return Ok(parsed);
            }
        }
    }
    Err(last_err)
}

fn fetch_qqmusic(track: &str, artist: &str, duration: f64) -> Result<Vec<LyricLine>, FetchErr> {
    if track.trim().is_empty() || artist.trim().is_empty() {
        return Err(FetchErr::NotFound);
    }
    let headers = "Referer: https://y.qq.com/\r\nAccept: application/json\r\n";
    let cleaned = clean_title(track);
    let (qt, qa) = (split_feature(&cleaned).0, split_feature(artist).0);
    let url = format!(
        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w={}&format=json&p=1&n=12",
        url_encode(&format!("{qt} {qa}"))
    );
    let body = http_get_with_headers(&url, headers, 5_000).map_err(|_| FetchErr::Network)?;
    let v: Value = serde_json::from_str(&body).map_err(|_| FetchErr::NotFound)?;
    if v["code"].as_i64() != Some(0) {
        return Err(FetchErr::Network);
    }
    let items = v
        .pointer("/data/song/list")
        .and_then(|x| x.as_array())
        .ok_or(FetchErr::NotFound)?;
    let wrapped: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(i, it)| {
            serde_json::json!({
                "id": i,
                "name": it["songname"],
                "artists": it["singer"],
                "duration": it["interval"].as_f64().unwrap_or(0.0) * 1000.0
            })
        })
        .collect();
    let idxs = pick_netease_candidates(&wrapped, track, artist, duration);
    let mut last_err = FetchErr::NotFound;
    for idx in idxs {
        let Some(mid) = items
            .get(idx as usize)
            .and_then(|it| it["songmid"].as_str())
            .filter(|m| !m.is_empty() && m.bytes().all(|b| b.is_ascii_alphanumeric()))
        else {
            continue;
        };
        let l_url = format!(
            "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={mid}&format=json&nobase64=1"
        );
        let Ok(lb) = http_get_with_headers(&l_url, headers, 5_000) else {
            last_err = FetchErr::Network;
            continue;
        };
        let Ok(lv) = serde_json::from_str::<Value>(&lb) else {
            continue;
        };
        if let Some(raw) = lv["lyric"].as_str().filter(|s| !s.trim().is_empty()) {
            let parsed = parse_lrc(raw);
            if has_body_timed(&parsed) {
                return Ok(parsed);
            }
        }
    }
    Err(last_err)
}

fn fetch_lrclib(track: &str, artist: &str, duration: f64) -> Result<Vec<LyricLine>, FetchErr> {
    let cleaned = clean_title(track);
    let (qt, qa) = (split_feature(&cleaned).0, split_feature(artist).0);
    let url = format!(
        "https://lrclib.net/api/search?track_name={}&artist_name={}",
        url_encode(qt),
        url_encode(qa)
    );
    let body = http_get_with_headers(&url, "Accept: application/json\r\n", 5_500)
        .map_err(|_| FetchErr::Network)?;
    let arr: Vec<Value> = serde_json::from_str(&body).map_err(|_| FetchErr::NotFound)?;
    let identity = song_identity(track, artist);
    let mut best: Option<(bool, f64, Vec<LyricLine>)> = None;

    for lead_only in [false, true] {
        for it in &arr {
            let name = it["trackName"].as_str().unwrap_or_default();
            let singer = it["artistName"].as_str().unwrap_or_default();
            if !credit_match(&identity, track, &song_identity(name, singer), lead_only) {
                continue;
            }
            let d = it["duration"].as_f64().unwrap_or(0.0);
            let diff = if duration > 0.0 && d > 0.0 {
                (d - duration).abs()
            } else {
                0.0
            };
            if duration > 0.0 && d > 0.0 && diff > (duration * 0.03).max(10.0) {
                continue;
            }
            if let Some(raw) = it["syncedLyrics"].as_str().filter(|s| !s.trim().is_empty()) {
                let parsed = parse_lrc(raw);
                if has_body_timed(&parsed) {
                    let roman = is_romanized(track, &parsed);
                    if best
                        .as_ref()
                        .is_none_or(|(br, bd, _)| (roman, diff) < (*br, *bd))
                    {
                        best = Some((roman, diff, parsed));
                    }
                }
            }
        }
        if best.is_some() {
            break;
        }
    }
    best.map(|(_, _, l)| l).ok_or(FetchErr::NotFound)
}

#[derive(Clone, Copy)]
enum Provider {
    NetEase,
    QqMusic,
    LrcLib,
}

fn fetch_online_cascade(
    order: &[Provider],
    track: &str,
    artist: &str,
    duration: f64,
) -> (Vec<LyricLine>, bool) {
    let mut attempts = vec![(track.to_string(), artist.to_string())];
    if artist.trim().is_empty() {
        if let Some((l, r)) = split_title_artist(track) {
            attempts.push((l.clone(), r.clone()));
            attempts.push((r, l));
        }
    }
    let bare = bare_title(track);
    if duration > 0.0 && bare != track.trim() {
        attempts.push((bare, artist.to_string()));
    }

    let mut roman_fallback: Option<Vec<LyricLine>> = None;
    let mut net_failed = false;

    for (t, a) in attempts {
        if t.trim().is_empty() || a.trim().is_empty() {
            continue;
        }
        for p in order {
            let res = match p {
                Provider::NetEase => fetch_netease(&t, &a, duration),
                Provider::QqMusic => fetch_qqmusic(&t, &a, duration),
                Provider::LrcLib => fetch_lrclib(&t, &a, duration),
            };
            match res {
                Ok(lines) if !is_romanized(&t, &lines) => return (lines, false),
                Ok(lines) => {
                    if roman_fallback.is_none() {
                        roman_fallback = Some(lines);
                    }
                }
                Err(FetchErr::Network) => net_failed = true,
                Err(FetchErr::NotFound) => {}
            }
        }
        if net_failed {
            break;
        }
    }
    (roman_fallback.unwrap_or_default(), net_failed)
}

pub fn fetch_lyrics_multi(
    source_id: &str,
    rid: Option<&str>,
    title: &str,
    artist: &str,
    duration: f64,
) -> Vec<LyricLine> {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() {
        return Vec::new();
    }

    // 1. Bodian local cache / KuWo direct API
    if let Some(r) = rid.map(str::trim).filter(|r| !r.is_empty()) {
        if let Some(text) = read_bodian_cached_lyric(r) {
            let lines = parse_lrc(&text);
            if has_body_timed(&lines) {
                return lines;
            }
        }
        let lines = fetch_bodian_remote(r, title, artist);
        if has_body_timed(&lines) {
            return lines;
        }
    }

    let lower = source_id.to_ascii_lowercase();
    let is_qq = lower.contains("qqmusic");
    let tag = if is_qq { "qq" } else { "common" };
    let path = cache_key(tag, title, artist, duration);
    if let Some(lines) = read_cache(&path) {
        if !is_romanized(title, &lines) {
            return lines;
        }
    }
    if is_negative_cached(&path) {
        return Vec::new();
    }

    let order: &[Provider] = if is_qq {
        &[Provider::QqMusic, Provider::NetEase, Provider::LrcLib]
    } else {
        &[Provider::NetEase, Provider::QqMusic, Provider::LrcLib]
    };

    let (lines, net_failed) = fetch_online_cascade(order, title, artist, duration);
    if !lines.is_empty() {
        if !is_romanized(title, &lines) {
            write_cache(&path, &lines);
        }
    } else if !net_failed {
        write_negative_cache(&path);
    }
    lines
}

/// Online album cover fallback via NetEase cloudsearch (strict same-song match).
pub fn search_cover_url(title: &str, artist: &str, duration: f64) -> Option<String> {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() || artist.is_empty() {
        return None;
    }
    let url = format!(
        "https://music.163.com/api/cloudsearch/pc?s={}&type=1&limit=10&offset=0",
        url_encode(&format!("{title} {artist}"))
    );
    let headers = "Referer: https://music.163.com\r\nAccept: application/json\r\n";
    let body = http_get_with_headers(&url, headers, 5_000).ok()?;
    let v: Value = serde_json::from_str(&body).ok()?;
    if v.get("code").and_then(|c| c.as_i64()) != Some(200) {
        return None;
    }
    let songs = v.pointer("/result/songs")?.as_array()?;
    let identity = song_identity(title, artist);
    for song in songs {
        let name = song.get("name")?.as_str()?;
        let singers = song
            .get("ar")
            .or_else(|| song.get("artists"))?
            .as_array()?
            .iter()
            .filter_map(|a| a.get("name").and_then(|x| x.as_str()))
            .collect::<Vec<_>>()
            .join("/");
        if !credit_match(&identity, title, &song_identity(name, &singers), false) {
            continue;
        }
        let len = song
            .get("dt")
            .or_else(|| song.get("duration"))
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0)
            / 1000.0;
        if duration > 0.0 && len > 0.0 && (len - duration).abs() > (duration * 0.03).max(10.0) {
            continue;
        }
        if let Some(pic) = song
            .pointer("/al/picUrl")
            .or_else(|| song.pointer("/album/picUrl"))
            .and_then(|x| x.as_str())
        {
            if pic.starts_with("http://") || pic.starts_with("https://") {
                return Some(format!("{pic}?param=256y256"));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc_kuwo_and_yrc_word_timings() {
        let kuwo = "[kuwo:114]\n[00:17.872]<1050,-1050>石<2191,259>板<3342,1362>桥\n";
        let lines = parse_lrc(kuwo);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "石板桥");
        assert_eq!(lines[0].words.len(), 3);

        let yrc = "[12000,2500](12000,500,0)你(12500,800,0)好(13300,1000,0)啊\n";
        let ylines = parse_lrc(yrc);
        assert_eq!(ylines.len(), 1);
        assert_eq!(ylines[0].text, "你好啊");
        assert_eq!(ylines[0].words.len(), 3);
        assert!((ylines[0].words[0].start_sec - 12.0).abs() < 1e-3);
    }

    #[test]
    fn splits_and_matches_multi_platform_titles() {
        assert_eq!(
            split_title_artist("晴天 - 周杰伦"),
            Some(("晴天".into(), "周杰伦".into()))
        );
        assert_eq!(bare_title("【电台】晴天 (Live)"), "晴天");
        assert_eq!(bare_title("Track (Official Video)"), "Track");
        let played = song_identity("Track (feat. Guest)", "Artist");
        let cand = song_identity("Track", "Guest / Artist");
        assert!(credit_match(&played, "Track (feat. Guest)", &cand, false));
    }

    #[test]
    fn detects_romanized_korean_lyrics() {
        let lines = vec![LyricLine {
            start: 1.0,
            text: "neoreul saranghae jeongmal saranghae neomu bogo sipeo".into(),
            words: Vec::new(),
        }];
        assert!(is_romanized("사랑해", &lines));
        assert!(!is_romanized("Love Song", &lines));
    }
}
