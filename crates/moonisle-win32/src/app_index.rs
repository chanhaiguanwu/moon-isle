use moonisle_core::launchpad::AppEntry;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Scan Programs plus one directory level. This runs on first launchpad open;
/// the shallow limit keeps UI latency predictable without a background cache.
pub fn scan_apps() -> Vec<AppEntry> {
    let mut roots = Vec::new();
    if let Some(p) = std::env::var_os("APPDATA") { roots.push(PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs")); }
    if let Some(p) = std::env::var_os("ProgramData") { roots.push(PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs")); }
    let mut apps = Vec::new();
    let mut seen = HashSet::new();
    for root in roots { scan_level(&root, 0, &mut seen, &mut apps); }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

fn scan_level(dir: &Path, depth: usize, seen: &mut HashSet<String>, apps: &mut Vec<AppEntry>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && depth == 0 { scan_level(&path, 1, seen, apps); continue; }
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else { continue };
        if !["lnk", "url", "exe"].iter().any(|e| ext.eq_ignore_ascii_case(e)) { continue; }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else { continue };
        let key = name.to_lowercase();
        if seen.insert(key) { apps.push(AppEntry { name, path: path.to_string_lossy().into_owned() }); }
    }
}

pub fn launch_app(path: &str) -> bool {
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    unsafe { ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(wide.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL).0 as isize > 32 }
}

pub fn recent_files() -> Vec<AppEntry> {
    let Some(root) = dirs::data_dir() else { return Vec::new() };
    let dir = root.join("Microsoft\\Windows\\Recent");
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries.flatten().filter_map(|e| {
        let p = e.path();
        if !p.extension()?.to_str()?.eq_ignore_ascii_case("lnk") { return None; }
        Some(AppEntry {
            name: p.file_stem()?.to_string_lossy().into_owned(),
            path: p.to_string_lossy().into_owned(),
        })
    }).collect()
}
