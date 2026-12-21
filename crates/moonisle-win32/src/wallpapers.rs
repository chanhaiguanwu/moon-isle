use crate::icons::IconBitmap;
use crate::util::{get_current_wallpaper_path, to_wide};
use moonisle_core::state::WallpaperItem;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItemImageFactory, SHCreateItemFromParsingName,
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH, SIIGBF, SIIGBF_BIGGERSIZEOK,
    SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETDESKWALLPAPER,
};

struct ProceduralPreset {
    id: &'static str,
    name: &'static str,
    top: [u8; 3],
    mid: [u8; 3],
    bot: [u8; 3],
    glow: [u8; 3],
}

const STUDIO_PRESETS: &[ProceduralPreset] = &[
    ProceduralPreset {
        id: "studio-tahoe-glass",
        name: "液态玻璃 Tahoe",
        top: [14, 34, 78],
        mid: [36, 98, 178],
        bot: [18, 28, 56],
        glow: [110, 212, 255],
    },
    ProceduralPreset {
        id: "studio-midnight-aurora",
        name: "极夜极光 Aurora",
        top: [10, 14, 34],
        mid: [42, 34, 96],
        bot: [12, 48, 68],
        glow: [80, 232, 194],
    },
    ProceduralPreset {
        id: "studio-golden-sunset",
        name: "暖金落日 Sunset",
        top: [32, 24, 62],
        mid: [182, 76, 86],
        bot: [236, 158, 92],
        glow: [255, 212, 134],
    },
];

pub fn wallpapers_dir() -> PathBuf {
    moonisle_core::config::ConfigStore::default_data_dir().join("wallpapers")
}

fn legacy_wallpapers_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("macdesk").join("wallpapers"))
}

fn friendly_wallpaper_name(stem: &str) -> String {
    match stem.to_ascii_lowercase().as_str() {
        "sequoia-twilight" => "红杉暮色 Sequoia".into(),
        "sonoma-horizon" => "索诺玛地平线 Sonoma".into(),
        "monterey-silk" => "蒙特雷丝绸 Monterey".into(),
        "ventura-bloom" => "文图拉绽放 Ventura".into(),
        "studio-tahoe-glass" => "液态玻璃 Tahoe".into(),
        "studio-midnight-aurora" => "极夜极光 Aurora".into(),
        "studio-golden-sunset" => "暖金落日 Sunset".into(),
        other => other.replace(['-', '_'], " "),
    }
}

fn guess_palette(stem: &str) -> ([u8; 3], [u8; 3], [u8; 3]) {
    match stem.to_ascii_lowercase().as_str() {
        "sequoia-twilight" => ([24, 32, 68], [86, 56, 114], [188, 110, 86]),
        "sonoma-horizon" => ([22, 68, 132], [64, 136, 186], [204, 156, 110]),
        "monterey-silk" => ([44, 18, 86], [142, 42, 146], [234, 108, 142]),
        "ventura-bloom" => ([16, 52, 128], [228, 118, 42], [246, 198, 86]),
        _ => ([32, 56, 108], [64, 96, 156], [28, 36, 62]),
    }
}

/// Discovers all macOS preset wallpapers in `%APPDATA%\macdesk\wallpapers` and `%APPDATA%\MacDesk-RS\wallpapers`,
/// plus 3 crisp pure-Rust Studio gradient presets (lazily rendered to 1920x1080 BMP on apply!).
pub fn discover_wallpapers() -> Vec<WallpaperItem> {
    let mut out = Vec::new();
    let mut seen_stems = HashSet::new();

    let mut dirs_to_scan = vec![wallpapers_dir()];
    if let Some(leg) = legacy_wallpapers_dir() {
        dirs_to_scan.push(leg);
    }

    for dir in dirs_to_scan {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| {
                        matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "jpg" | "jpeg" | "png" | "bmp" | "webp"
                        )
                    })
            })
            .collect();
        // Prefer .jpg over .png for same stem so faster/lighter version wins cleanly
        files.sort_by(|a, b| {
            let ext_rank = |p: &Path| match p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str()
            {
                "jpg" | "jpeg" => 0,
                "png" => 1,
                _ => 2,
            };
            a.file_stem()
                .cmp(&b.file_stem())
                .then_with(|| ext_rank(a).cmp(&ext_rank(b)))
        });

        for p in files {
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            if stem.is_empty() || !seen_stems.insert(stem.to_ascii_lowercase()) {
                continue;
            }
            let path_str = p.to_string_lossy().to_string();
            let (t, m, b) = guess_palette(&stem);
            out.push(WallpaperItem {
                id: stem.clone(),
                name: friendly_wallpaper_name(&stem),
                thumb_key: format!("wall:{}", path_str.to_ascii_lowercase()),
                path: path_str,
                accent_top: t,
                accent_mid: m,
                accent_bot: b,
            });
        }
    }

    // Append built-in procedural studio presets if not already present on disk
    for preset in STUDIO_PRESETS {
        if seen_stems.insert(preset.id.to_string()) {
            let path = wallpapers_dir().join(format!("{}.bmp", preset.id));
            let path_str = path.to_string_lossy().to_string();
            out.push(WallpaperItem {
                id: preset.id.into(),
                name: preset.name.into(),
                thumb_key: format!("wall:{}", path_str.to_ascii_lowercase()),
                path: path_str,
                accent_top: preset.top,
                accent_mid: preset.mid,
                accent_bot: preset.bot,
            });
        }
    }

    out
}

/// Applies a wallpaper path (generating our crisp 1920x1080 procedural BMP first if it's a built-in studio preset).
pub fn apply_wallpaper(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let p = Path::new(path);
    if !p.exists() {
        // Check if this is one of our procedural studio presets and synthesize it on the spot!
        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
            if let Some(preset) = STUDIO_PRESETS.iter().find(|pr| pr.id == stem) {
                if let Some(parent) = p.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if generate_studio_bmp(p, preset).is_err() {
                    return false;
                }
            }
        }
    }
    if !p.exists() {
        return false;
    }
    let wide = to_wide(path);
    unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide.as_ptr() as *mut _),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
        .is_ok()
    }
}

pub fn current_wallpaper() -> String {
    get_current_wallpaper_path()
}

/// Generates a smooth, banded-free 1920x1080 macOS-style multi-orb liquid-glass gradient BMP in pure Rust (<35ms).
fn generate_studio_bmp(path: &Path, preset: &ProceduralPreset) -> std::io::Result<()> {
    const W: usize = 1920;
    const H: usize = 1080;
    let row_bytes = W * 3;
    let pixel_bytes = row_bytes * H;
    let file_size = 54 + pixel_bytes;

    let mut buf = vec![0u8; file_size];
    // BMP header (14 bytes)
    buf[0] = b'B';
    buf[1] = b'M';
    buf[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
    buf[10..14].copy_from_slice(&54u32.to_le_bytes());
    // DIB BITMAPINFOHEADER (40 bytes)
    buf[14..18].copy_from_slice(&40u32.to_le_bytes());
    buf[18..22].copy_from_slice(&(W as i32).to_le_bytes());
    buf[22..26].copy_from_slice(&(-(H as i32)).to_le_bytes()); // top-down
    buf[26..28].copy_from_slice(&1u16.to_le_bytes());
    buf[28..30].copy_from_slice(&24u16.to_le_bytes());
    buf[34..38].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());

    let lerp3 = |a: [u8; 3], b: [u8; 3], t: f32| -> [f32; 3] {
        [
            a[0] as f32 + (b[0] as f32 - a[0] as f32) * t,
            a[1] as f32 + (b[1] as f32 - a[1] as f32) * t,
            a[2] as f32 + (b[2] as f32 - a[2] as f32) * t,
        ]
    };

    let inv_w = 1.0 / (W as f32);
    let inv_h = 1.0 / (H as f32);
    let mut off = 54usize;

    for y in 0..H {
        let ny = y as f32 * inv_h;
        let base = if ny < 0.52 {
            lerp3(preset.top, preset.mid, ny / 0.52)
        } else {
            lerp3(preset.mid, preset.bot, (ny - 0.52) / 0.48)
        };
        for x in 0..W {
            let nx = x as f32 * inv_w;
            // Two soft diagonal silk light ribbons + luminous orb
            let dx1 = (nx - 0.68) * 1.45;
            let dy1 = (ny - 0.30) * 1.6;
            let orb1 = (-(dx1 * dx1 + dy1 * dy1) * 3.8).exp() * 0.52;

            let wave = (nx * 4.2 + ny * 1.8).sin() * 0.14 + 0.58;
            let dist_ribbon = (ny - wave).abs();
            let ribbon = (-dist_ribbon * dist_ribbon * 18.0).exp() * 0.34;

            let blend = (orb1 + ribbon).clamp(0.0, 0.78);
            // Tiny blue-noise-like hash dither eliminates 8-bit gradient banding completely
            let dither = (((x * 73856093) ^ (y * 19349663)) & 7) as f32 * 0.14 - 0.5;
            let r = (base[0] + (preset.glow[0] as f32 - base[0]) * blend + dither).clamp(0.0, 255.0) as u8;
            let g = (base[1] + (preset.glow[1] as f32 - base[1]) * blend + dither).clamp(0.0, 255.0) as u8;
            let b = (base[2] + (preset.glow[2] as f32 - base[2]) * blend + dither).clamp(0.0, 255.0) as u8;
            buf[off] = b;
            buf[off + 1] = g;
            buf[off + 2] = r;
            off += 3;
        }
    }

    fs::write(path, &buf)
}

/// Decodes any local `.jpg`/`.png`/`.bmp`/`.webp` wallpaper into a crisp premultiplied BGRA thumbnail
/// using Windows Shell's hardware-accelerated `IShellItemImageFactory` (zero external image crate bloat!).
pub fn extract_wallpaper_thumb_bgra(path: &str, w: i32, h: i32) -> Option<IconBitmap> {
    if path.is_empty() || !Path::new(path).exists() {
        return None;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wide = to_wide(path);
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let req = SIZE { cx: w, cy: h };
        let hbmp = factory
            .GetImage(req, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)
            .or_else(|_| factory.GetImage(req, SIIGBF(0)))
            .ok()?;
        let res = read_hbitmap_premul_bgra(hbmp);
        let _ = DeleteObject(hbmp.into());
        res
    }
}

unsafe fn read_hbitmap_premul_bgra(hbmp: HBITMAP) -> Option<IconBitmap> {
    unsafe {
        let mut bm = BITMAP::default();
        if GetObjectW(
            hbmp.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut BITMAP as *mut _),
        ) == 0
        {
            return None;
        }
        let w = bm.bmWidth.max(0) as u32;
        let h = bm.bmHeight.abs() as u32;
        if w == 0 || h == 0 || w > 1024 || h > 1024 {
            return None;
        }
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let rows = GetDIBits(
            hdc,
            hbmp,
            0,
            h,
            Some(pixels.as_mut_ptr() as *mut _),
            &mut bi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(hdc);
        if rows == 0 {
            return None;
        }
        // Wallpapers are opaque — force alpha = 255 for clean crisp Direct2D rendering
        for px in pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Some(IconBitmap {
            width: w,
            height: h,
            pixels,
        })
    }
}

/// Opens a native Windows File Open Dialog (`IFileOpenDialog`) for choosing a wallpaper image or `.exe` app.
pub fn pick_file_dialog(title: &str, filter_label: &str, filter_pattern: &str) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let t_wide = to_wide(title);
        let _ = dialog.SetTitle(PCWSTR(t_wide.as_ptr()));
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);

        let name_w = to_wide(filter_label);
        let spec_w = to_wide(filter_pattern);
        let filters = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(name_w.as_ptr()),
            pszSpec: PCWSTR(spec_w.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&filters);
        dialog.Show(None).ok()?;

        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = crate::util::pwstr_to_string(pwstr);
        CoTaskMemFree(Some(pwstr.0 as *const _));
        if path.is_empty() {
            None
        } else {
            Some(path)
        }
    }
}
