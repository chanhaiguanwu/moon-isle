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

/// Detected MyDockFinder installation and runtime environment.
#[derive(Debug, Clone, Default)]
pub struct MyDockFinderEnv {
    pub installed: bool,
    pub running: bool,
    pub root_dir: Option<PathBuf>,
    pub has_launchpad_dir: bool,
}

fn is_mydockfinder_dir(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    const MARKERS: &[&str] = &[
        "config.ini",
        "padconfig.xml",
        "Dock_64.exe",
        "MyDock.exe",
        "Dock.exe",
        "launchpad",
    ];
    MARKERS.iter().any(|m| dir.join(m).exists())
}

/// Finds MyDockFinder's root directory (from running process first, then common install paths).
pub fn mydockfinder_root_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = finder_install_dir() {
        candidates.push(dir);
    }
    for path in [
        r"C:\MyDockFinder",
        r"D:\MyDockFinder",
        r"E:\MyDockFinder",
        r"C:\Program Files\MyDockFinder",
        r"C:\Program Files (x86)\MyDockFinder",
        r"C:\Program Files (x86)\Steam\steamapps\common\MyDockFinder",
        r"D:\SteamLibrary\steamapps\common\MyDockFinder",
        r"E:\SteamLibrary\steamapps\common\MyDockFinder",
        r"D:\Steam\steamapps\common\MyDockFinder",
    ] {
        candidates.push(PathBuf::from(path));
    }
    candidates.into_iter().find(|p| is_mydockfinder_dir(p))
}

/// Unified detection snapshot for MyDockFinder presence, runtime status, and launchpad folder.
pub fn detect_mydockfinder() -> MyDockFinderEnv {
    let running = finder_install_dir().is_some()
        || crate::finder_watch::finder_bar_snapshot().visible;
    let root_dir = mydockfinder_root_dir();
    let installed = root_dir.is_some();
    let has_launchpad_dir = root_dir
        .as_ref()
        .is_some_and(|p| p.join("launchpad").is_dir());
    MyDockFinderEnv {
        installed,
        running,
        root_dir,
        has_launchpad_dir,
    }
}

/// Finds MyDockFinder's `launchpad` folder (from running process first, then common install paths).
pub fn mydockfinder_launchpad_dir() -> Option<PathBuf> {
    mydockfinder_root_dir()
        .map(|p| p.join("launchpad"))
        .filter(|p| p.is_dir())
}

fn unescape_xml_text(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Parses MyDockFinder `padconfig.xml` into an ordered list of app names matching `<page1>..<pageN>`
/// and `<ico1>..<icoM>` in numeric order.
pub fn parse_padconfig_xml(xml: &str) -> Vec<String> {
    let mut pages: Vec<(usize, Vec<(usize, String)>)> = Vec::new();
    let mut rest = xml;
    while let Some(p_start) = rest.find("<page") {
        let after_tag = &rest[p_start + 5..];
        let Some(gt) = after_tag.find('>') else { break };
        let page_num_str = after_tag[..gt].trim();
        let page_num = page_num_str.parse::<usize>().unwrap_or(usize::MAX);
        let close_tag = format!("</page{}>", page_num_str);
        let content_start = &after_tag[gt + 1..];
        let Some(p_end) = content_start.find(&close_tag) else {
            rest = content_start;
            continue;
        };
        let page_body = &content_start[..p_end];
        let mut icons: Vec<(usize, String)> = Vec::new();
        let mut inner = page_body;
        while let Some(i_start) = inner.find("<ico") {
            let after_ico = &inner[i_start + 4..];
            let Some(igt) = after_ico.find('>') else { break };
            let ico_num_str = after_ico[..igt].trim();
            let ico_num = ico_num_str.parse::<usize>().unwrap_or(usize::MAX);
            let ico_close = format!("</ico{}>", ico_num_str);
            let val_start = &after_ico[igt + 1..];
            let Some(i_end) = val_start.find(&ico_close) else {
                inner = val_start;
                continue;
            };
            let name = unescape_xml_text(val_start[..i_end].trim());
            if !name.is_empty() {
                icons.push((ico_num, name));
            }
            inner = &val_start[i_end + ico_close.len()..];
        }
        icons.sort_by_key(|(idx, _)| *idx);
        pages.push((page_num, icons));
        rest = &content_start[p_end + close_tag.len()..];
    }
    pages.sort_by_key(|(p, _)| *p);

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (_, icons) in pages {
        for (_, name) in icons {
            if seen.insert(name.to_lowercase()) {
                out.push(name);
            }
        }
    }
    out
}

/// Reads the live MyDockFinder `padconfig.xml` launchpad icon order if present.
pub fn read_mydockfinder_pad_order() -> Vec<String> {
    let Some(root) = mydockfinder_root_dir() else {
        return Vec::new();
    };
    let xml_path = root.join("padconfig.xml");
    let Ok(bytes) = fs::read(xml_path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    parse_padconfig_xml(&text)
}

/// Removes a user-added entry from MoonIsle's custom launchpad folder or `custom_apps.json`.
pub fn remove_custom_entry(path: &str) -> bool {
    let mut removed = false;
    let p = Path::new(path);
    if let Some(custom_dir) = custom_launchpad_dir() {
        if p.starts_with(&custom_dir) && p.exists() && fs::remove_file(p).is_ok() {
            removed = true;
        }
    }
    let mut list = load_custom_entries();
    let before = list.len();
    list.retain(|e| !e.path.eq_ignore_ascii_case(path));
    if list.len() != before {
        save_custom_entries(&list);
        removed = true;
    }
    removed
}

/// Opens a native Windows multi-select file picker for adding `.lnk`/`.exe`/`.url` shortcuts.
pub fn pick_app_files_dialog() -> Vec<String> {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct OpenFileNameW {
        lStructSize: u32,
        hwndOwner: isize,
        hInstance: isize,
        lpstrFilter: *const u16,
        lpstrCustomFilter: *mut u16,
        nMaxCustFilter: u32,
        nFilterIndex: u32,
        lpstrFile: *mut u16,
        nMaxFile: u32,
        lpstrFileTitle: *mut u16,
        nMaxFileTitle: u32,
        lpstrInitialDir: *const u16,
        lpstrTitle: *const u16,
        Flags: u32,
        nFileOffset: u16,
        nFileExtension: u16,
        lpstrDefExt: *const u16,
        lCustData: isize,
        lpfnHook: isize,
        lpTemplateName: *const u16,
        pvReserved: *mut core::ffi::c_void,
        dwReserved: u32,
        FlagsEx: u32,
    }

    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
    }

    let filter: Vec<u16> = "应用程序与快捷方式 (*.lnk;*.exe;*.url)\0*.lnk;*.exe;*.url\0所有文件 (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "选择要添加到启动台的应用或快捷方式\0"
        .encode_utf16()
        .collect();
    let mut buf = vec![0u16; 32_768];
    const OFN_ALLOWMULTISELECT: u32 = 0x0000_0200;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_EXPLORER: u32 = 0x0008_0000;
    const OFN_NODEREFERENCELINKS: u32 = 0x0010_0000;

    let mut ofn = OpenFileNameW {
        lStructSize: std::mem::size_of::<OpenFileNameW>() as u32,
        hwndOwner: 0,
        hInstance: 0,
        lpstrFilter: filter.as_ptr(),
        lpstrCustomFilter: std::ptr::null_mut(),
        nMaxCustFilter: 0,
        nFilterIndex: 1,
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        lpstrFileTitle: std::ptr::null_mut(),
        nMaxFileTitle: 0,
        lpstrInitialDir: std::ptr::null(),
        lpstrTitle: title.as_ptr(),
        Flags: OFN_ALLOWMULTISELECT | OFN_FILEMUSTEXIST | OFN_EXPLORER | OFN_NODEREFERENCELINKS,
        nFileOffset: 0,
        nFileExtension: 0,
        lpstrDefExt: std::ptr::null(),
        lCustData: 0,
        lpfnHook: 0,
        lpTemplateName: std::ptr::null(),
        pvReserved: std::ptr::null_mut(),
        dwReserved: 0,
        FlagsEx: 0,
    };

    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return Vec::new();
    }

    let mut parts = Vec::new();
    let mut start = 0usize;
    while start < buf.len() {
        let Some(rel_end) = buf[start..].iter().position(|&c| c == 0) else { break };
        if rel_end == 0 {
            break;
        }
        parts.push(String::from_utf16_lossy(&buf[start..start + rel_end]));
        start += rel_end + 1;
    }

    match parts.len() {
        0 => Vec::new(),
        1 => parts,
        _ => {
            let dir = Path::new(&parts[0]);
            parts[1..]
                .iter()
                .map(|name| dir.join(name).to_string_lossy().into_owned())
                .collect()
        }
    }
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

/// Returns true if `path` belongs to MoonIsle's own custom launchpad directory or `custom_apps.json`.
pub fn is_custom_entry(path: &str) -> bool {
    if let Some(custom_dir) = custom_launchpad_dir() {
        if Path::new(path).starts_with(&custom_dir) {
            return true;
        }
    }
    load_custom_entries()
        .iter()
        .any(|e| e.path.eq_ignore_ascii_case(path))
}

/// Adds an entry chosen from the built-in installed-apps catalog into MoonIsle's launchpad.
pub fn add_catalog_entry(name: &str, path: &str) -> bool {
    let src = Path::new(path);
    if !src.exists() {
        return false;
    }
    let ext = src
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "lnk" | "url") {
        if let (Some(dir), Some(fname)) = (custom_launchpad_dir(), src.file_name()) {
            let dst = dir.join(fname);
            if dst.exists() {
                return true;
            }
            if src != dst && fs::copy(src, &dst).is_ok() {
                return true;
            }
        }
    }
    let mut list = load_custom_entries();
    if list.iter().any(|e| e.path.eq_ignore_ascii_case(path)) {
        return false;
    }
    list.push(AppEntry {
        name: name.to_string(),
        path: path.to_string(),
    });
    save_custom_entries(&list);
    true
}

fn is_noise_shortcut_name(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    if matches!(lower.as_str(), "help" | "帮助" | "说明" | "文档") {
        return true;
    }
    const NOISE_KEYWORDS: &[&str] = &[
        "uninstall",
        "卸载",
        "readme",
        "read me",
        "license",
        "许可",
        "changelog",
        "release notes",
        "documentation",
        "manual",
        "帮助文档",
        "使用说明",
        "官网",
        "主页",
        "website",
        "homepage",
        "report a bug",
        "repair",
        "修复工具",
        "更新日志",
    ];
    NOISE_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

fn desktop_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(d) = dirs::desktop_dir() {
        if d.is_dir() {
            roots.push(d);
        }
    }
    let public = PathBuf::from(r"C:\Users\Public\Desktop");
    if public.is_dir() {
        roots.push(public);
    }
    roots
}

fn start_menu_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(p) = std::env::var_os("APPDATA") {
        let d = PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs");
        if d.is_dir() {
            roots.push(d);
        }
    }
    if let Some(p) = std::env::var_os("ProgramData") {
        let d = PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs");
        if d.is_dir() {
            roots.push(d);
        }
    }
    roots
}

/// Scans launchpad apps respecting user source preference and optional MyDockFinder sync.
/// Always includes MoonIsle's own custom/dragged entries first.
pub fn scan_apps_with_options(source_mode: &str, sync_mydockfinder: bool) -> Vec<AppEntry> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();

    if let Some(dir) = custom_launchpad_dir() {
        scan_level(&dir, 0, 1, false, &mut seen, &mut apps);
    }
    for entry in load_custom_entries() {
        let key = entry.name.to_lowercase();
        if seen.insert(key) {
            apps.push(entry);
        }
    }

    if sync_mydockfinder {
        if let Some(mdf_dir) = mydockfinder_launchpad_dir() {
            let before = apps.len();
            scan_level(&mdf_dir, 0, 1, false, &mut seen, &mut apps);
            if apps.len() > before || !apps.is_empty() {
                apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                return apps;
            }
        }
    }

    match source_mode {
        "custom" => {}
        "all" => {
            for root in desktop_roots() {
                scan_level(&root, 0, 0, true, &mut seen, &mut apps);
            }
            for root in start_menu_roots() {
                scan_level(&root, 0, 2, true, &mut seen, &mut apps);
            }
        }
        _ => {
            // "desktop" smart default: scan user & public desktop; supplement with Start Menu if sparse.
            for root in desktop_roots() {
                scan_level(&root, 0, 0, true, &mut seen, &mut apps);
            }
            if apps.len() < 4 {
                for root in start_menu_roots() {
                    scan_level(&root, 0, 2, true, &mut seen, &mut apps);
                }
            }
        }
    }

    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

/// Prefer MyDockFinder's launchpad folder + user-dragged MoonIsle shortcuts;
/// fall back to smart Desktop / Start Menu scanning when no Dock launchpad is present.
pub fn scan_apps() -> Vec<AppEntry> {
    scan_apps_with_options("desktop", true)
}

/// Scans installed Windows shortcuts from Desktop and Start Menu for the built-in App Picker.
pub fn scan_installed_catalog() -> Vec<AppEntry> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();
    for root in desktop_roots() {
        scan_level(&root, 0, 0, true, &mut seen, &mut apps);
    }
    for root in start_menu_roots() {
        scan_level(&root, 0, 2, true, &mut seen, &mut apps);
    }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

#[cfg(test)]
mod tests {
    use super::parse_padconfig_xml;

    #[test]
    fn parses_padconfig_xml_in_numeric_page_and_icon_order() {
        let sample = r#"<?xml version="1.0"?>
<pad>
  <page2>
    <ico2>SecondB</ico2>
    <ico1>SecondA</ico1>
  </page2>
  <page1>
    <ico10>Tenth</ico10>
    <ico2>Two &amp; Half</ico2>
    <ico1>First</ico1>
  </page1>
</pad>"#;
        let out = parse_padconfig_xml(sample);
        assert_eq!(out, vec!["First", "Two & Half", "Tenth", "SecondA", "SecondB"]);
    }
}

fn scan_level(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    filter_noise: bool,
    seen: &mut HashSet<String>,
    apps: &mut Vec<AppEntry>,
) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < max_depth {
                scan_level(&path, depth + 1, max_depth, filter_noise, seen, apps);
            }
            continue;
        }
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else { continue };
        if !["lnk", "url", "exe"].iter().any(|e| ext.eq_ignore_ascii_case(e)) { continue; }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else { continue };
        if filter_noise && is_noise_shortcut_name(&name) { continue; }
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
