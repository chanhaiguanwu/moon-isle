use crate::finder_watch::finder_install_dir;
use moonisle_core::launchpad::AppEntry;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Returns MoonIsle's own drag-in launchpad folder (`%APPDATA%/MoonIsle/launchpad`).
pub fn custom_launchpad_dir() -> Option<PathBuf> {
    let dir = dirs::config_dir()?.join("MoonIsle").join("launchpad");
    let _ = fs::create_dir_all(&dir);
    Some(dir)
}

fn custom_entries_file() -> Option<PathBuf> {
    Some(custom_launchpad_dir()?.join("custom_apps.json"))
}

fn load_custom_entries() -> Vec<AppEntry> {
    let Some(path) = custom_entries_file() else { return Vec::new() };
    let Ok(raw) = fs::read_to_string(path) else { return Vec::new() };
    let Ok(items) = serde_json::from_str::<Vec<(String, String)>>(&raw) else { return Vec::new() };
    items
        .into_iter()
        .filter(|(_, p)| Path::new(p).exists())
        .map(|(name, path)| AppEntry { name, path })
        .collect()
}

fn save_custom_entries(entries: &[AppEntry]) {
    let Some(path) = custom_entries_file() else { return };
    let data: Vec<(&str, &str)> = entries.iter().map(|e| (e.name.as_str(), e.path.as_str())).collect();
    if let Ok(json) = serde_json::to_string_pretty(&data) {
        let _ = fs::write(path, json);
    }
}

/// Finds MyDockFinder's `launchpad` folder (from running process first, then common install paths).
pub fn mydockfinder_launchpad_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = finder_install_dir() {
        candidates.push(dir.join("launchpad"));
    }
    candidates.push(PathBuf::from(r"D:\MyDockFinder\launchpad"));
    candidates.push(PathBuf::from(r"C:\Program Files\MyDockFinder\launchpad"));
    candidates.push(PathBuf::from(r"C:\Program Files (x86)\MyDockFinder\launchpad"));
    candidates.into_iter().find(|p| p.is_dir())
}

/// Adds user-dragged shortcuts/executables to MoonIsle's launchpad (MyDockFinder-style drag-in).
pub fn add_dropped_shortcuts(paths: &[String]) -> usize {
    let mut added = 0usize;
    let custom_dir = custom_launchpad_dir();
    let mut custom_list = load_custom_entries();
    let mut list_changed = false;

    for raw in paths {
        let src = Path::new(raw);
        if !src.exists() {
            continue;
        }
        let ext = src.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
        if matches!(ext.as_str(), "lnk" | "url") {
            if let (Some(dir), Some(fname)) = (&custom_dir, src.file_name()) {
                let dst = dir.join(fname);
                if src != dst && fs::copy(src, &dst).is_ok() {
                    added += 1;
                }
            }
        } else if let Some(stem) = src.file_stem().and_then(|s| s.to_str()) {
            let p_str = src.to_string_lossy().into_owned();
            if !custom_list.iter().any(|e| e.path.eq_ignore_ascii_case(&p_str)) {
                custom_list.push(AppEntry { name: stem.to_string(), path: p_str });
                list_changed = true;
                added += 1;
            }
        }
    }
    if list_changed {
        save_custom_entries(&custom_list);
    }
    added
}

/// Prefer MyDockFinder's launchpad folder + user-dragged MoonIsle shortcuts;
/// fall back to Start Menu only when neither has any shortcuts.
pub fn scan_apps() -> Vec<AppEntry> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();

    if let Some(dir) = custom_launchpad_dir() {
        scan_level(&dir, 0, &mut seen, &mut apps);
    }
    for entry in load_custom_entries() {
        let key = entry.name.to_lowercase();
        if seen.insert(key) {
            apps.push(entry);
        }
    }
    if let Some(mdf_dir) = mydockfinder_launchpad_dir() {
        scan_level(&mdf_dir, 0, &mut seen, &mut apps);
    }

    if apps.is_empty() {
        let mut roots = Vec::new();
        if let Some(p) = std::env::var_os("APPDATA") {
            roots.push(PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs"));
        }
        if let Some(p) = std::env::var_os("ProgramData") {
            roots.push(PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs"));
        }
        for root in roots {
            scan_level(&root, 0, &mut seen, &mut apps);
        }
    }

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
