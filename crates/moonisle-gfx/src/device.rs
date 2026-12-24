use anyhow::{anyhow, Context, Result};
use parking_lot::Mutex;
use std::collections::HashMap;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{DCompositionCreateDevice, IDCompositionDevice};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIDevice3, IDXGIFactory2, IDXGIFactory6,
    DXGI_GPU_PREFERENCE_MINIMUM_POWER,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextWeight {
    Normal,
    Medium,
    SemiBold,
    Bold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TextFormatKey {
    size_tenths: u16,
    weight: TextWeight,
    align: TextAlign,
    wrap: bool,
    v_center: bool,
    serif: bool,
}

/// Shared singleton GPU device hosting Direct3D 11 + DXGI + DirectComposition + Direct2D 1.1 + DirectWrite.
/// All 20+ transparent shell/popover/overlay windows share ONE device and ONE GPU icon bitmap cache!
pub struct GpuDevice {
    pub d3d_device: ID3D11Device,
    pub dxgi_device: IDXGIDevice,
    pub dxgi_factory: IDXGIFactory2,
    pub d2d_factory: ID2D1Factory1,
    pub d2d_device: ID2D1Device,
    pub dcomp_device: IDCompositionDevice,
    pub dwrite_factory: IDWriteFactory,
    pub shared_upload_ctx: ID2D1DeviceContext,
    text_formats: Mutex<HashMap<TextFormatKey, IDWriteTextFormat>>,
    icon_bitmaps: Mutex<HashMap<String, ID2D1Bitmap1>>,
}

impl GpuDevice {
    pub fn new() -> Result<Self> {
        unsafe {
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut d3d_device: Option<ID3D11Device> = None;

            // Prefer low-power integrated GPU (e.g. Intel Iris Xe) on dual-GPU laptops:
            // avoids waking discrete dGPU on battery, avoids cross-GPU copy, and cuts driver RAM by 30-45 MB!
            let min_power_adapter: Option<IDXGIAdapter1> = CreateDXGIFactory1::<IDXGIFactory6>()
                .ok()
                .and_then(|f6| f6.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_MINIMUM_POWER).ok());

            let hr = if let Some(ref adapter) = min_power_adapter {
                D3D11CreateDevice(
                    adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    windows::Win32::Foundation::HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    None,
                    None,
                )
            } else {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    windows::Win32::Foundation::HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    None,
                    None,
                )
            };
            if hr.is_err() || d3d_device.is_none() {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    windows::Win32::Foundation::HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    None,
                    None,
                )
                .context("D3D11CreateDevice (HARDWARE & WARP fallback)")?;
            }
            let d3d_device = d3d_device.ok_or_else(|| anyhow!("missing ID3D11Device"))?;
            let dxgi_device: IDXGIDevice = d3d_device.cast()?;
            let dxgi_adapter = dxgi_device.GetAdapter()?;
            let dxgi_factory: IDXGIFactory2 = dxgi_adapter.GetParent()?;

            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .context("D2D1CreateFactory")?;
            let d2d_device = d2d_factory
                .CreateDevice(&dxgi_device)
                .context("CreateDevice(D2D)")?;
            let dcomp_device: IDCompositionDevice =
                DCompositionCreateDevice(&dxgi_device).context("DCompositionCreateDevice")?;
            let dwrite_factory: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).context("DWriteCreateFactory")?;
            let shared_upload_ctx = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .context("shared upload D2D ctx")?;

            Ok(Self {
                d3d_device,
                dxgi_device,
                dxgi_factory,
                d2d_factory,
                d2d_device,
                dcomp_device,
                dwrite_factory,
                shared_upload_ctx,
                text_formats: Mutex::new(HashMap::with_capacity(32)),
                icon_bitmaps: Mutex::new(HashMap::with_capacity(128)),
            })
        }
    }

    pub fn text_format(
        &self,
        size: f32,
        weight: TextWeight,
        align: TextAlign,
        wrap: bool,
        v_center: bool,
    ) -> Result<IDWriteTextFormat> {
        self.text_format_family(size, weight, align, wrap, v_center, false)
    }

    pub fn text_format_family(
        &self,
        size: f32,
        weight: TextWeight,
        align: TextAlign,
        wrap: bool,
        v_center: bool,
        serif: bool,
    ) -> Result<IDWriteTextFormat> {
        let key = TextFormatKey {
            size_tenths: (size * 10.0).round().clamp(60.0, 2000.0) as u16,
            weight,
            align,
            wrap,
            v_center,
            serif,
        };
        if let Some(existing) = self.text_formats.lock().get(&key) {
            return Ok(existing.clone());
        }

        let dw_weight = match weight {
            TextWeight::Normal => DWRITE_FONT_WEIGHT_NORMAL,
            TextWeight::Medium => DWRITE_FONT_WEIGHT_MEDIUM,
            TextWeight::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            TextWeight::Bold => DWRITE_FONT_WEIGHT_BOLD,
        };

        let family: Vec<u16> = if serif {
            "Noto Serif SC\0"
        } else {
            "Microsoft YaHei UI\0"
        }
        .encode_utf16()
        .collect();
        let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();

        unsafe {
            let fmt = self.dwrite_factory.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                dw_weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                PCWSTR(locale.as_ptr()),
            )?;

            let ta = match align {
                TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            };
            let _ = fmt.SetTextAlignment(ta);
            let _ = fmt.SetParagraphAlignment(if v_center {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            });
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });

            if !wrap {
                if let Ok(ellipsis) = self.dwrite_factory.CreateEllipsisTrimmingSign(&fmt) {
                    let trim = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    let _ = fmt.SetTrimming(&trim, &ellipsis);
                }
            }

            self.text_formats.lock().insert(key, fmt.clone());
            Ok(fmt)
        }
    }

    /// Uploads a premultiplied BGRA32 icon bitmap ONCE onto the shared `ID2D1Device` so all windows
    /// can render it directly on the GPU with zero duplicate VRAM copies.
    pub fn get_or_upload_bgra(
        &self,
        key: &str,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Option<ID2D1Bitmap1> {
        if let Some(hit) = self.icon_bitmaps.lock().get(key) {
            return Some(hit.clone());
        }
        let pitch = width.checked_mul(4)?;
        let needed = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))?;
        if width == 0 || height == 0 || pixels.len() < needed {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            ..Default::default()
        };
        let sz = windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width, height };
        unsafe {
            let bmp = self
                .shared_upload_ctx
                .CreateBitmap(sz, Some(pixels.as_ptr() as *const _), pitch, &props)
                .ok()?;
            let mut cache = self.icon_bitmaps.lock();
            if cache.len() >= 256 {
                cache.clear();
            }
            cache.insert(key.to_string(), bmp.clone());
            Some(bmp)
        }
    }

    /// Uploads a transient premultiplied BGRA32 bitmap on the shared device without caching it,
    /// so short-lived animation snapshots free VRAM automatically when dropped.
    pub fn create_transient_bgra_bitmap(
        &self,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Option<ID2D1Bitmap1> {
        let pitch = width.checked_mul(4)?;
        let needed = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))?;
        if width == 0 || height == 0 || pixels.len() < needed {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            ..Default::default()
        };
        let sz = windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width, height };
        unsafe {
            self.shared_upload_ctx
                .CreateBitmap(sz, Some(pixels.as_ptr() as *const _), pitch, &props)
                .ok()
        }
    }

    pub fn get_cached_bitmap(&self, key: &str) -> Option<ID2D1Bitmap1> {
        self.icon_bitmaps.lock().get(key).cloned()
    }

    /// Pre-scaled cover cache: renders `src` once into a `px`x`px` target
    /// bitmap (high-quality cubic) and caches it under `key`, so per-frame
    /// draws during the expand/collapse morph blit a near-final-size bitmap
    /// instead of re-resampling the full 160px cover every frame.
    /// Callers key by cover URL + size tier, so a track change naturally
    /// misses; stale tiers of other covers are evicted here.
    pub fn get_or_create_prescaled(
        &self,
        key: &str,
        src: &ID2D1Bitmap1,
        px: u32,
    ) -> Option<ID2D1Bitmap1> {
        if let Some(hit) = self.icon_bitmaps.lock().get(key) {
            return Some(hit.clone());
        }
        if px == 0 {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            ..Default::default()
        };
        unsafe {
            let target = self
                .shared_upload_ctx
                .CreateBitmap(D2D_SIZE_U { width: px, height: px }, None, 0, &props)
                .ok()?;
            self.shared_upload_ctx.SetTarget(&target);
            self.shared_upload_ctx.BeginDraw();
            let dst = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: px as f32,
                bottom: px as f32,
            };
            let src_sz = src.GetPixelSize();
            let sw = src_sz.width as f32;
            let sh = src_sz.height as f32;
            let src_crop = if sw > 0.0 && sh > 0.0 {
                let side = sw.min(sh);
                let ox = (sw - side) * 0.5;
                let oy = (sh - side) * 0.5;
                Some(D2D_RECT_F {
                    left: ox,
                    top: oy,
                    right: ox + side,
                    bottom: oy + side,
                })
            } else {
                None
            };
            self.shared_upload_ctx.DrawBitmap(
                src,
                Some(&dst),
                1.0,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                src_crop.as_ref().map(|r| r as *const _),
                None,
            );
            let ok = self.shared_upload_ctx.EndDraw(None, None).is_ok();
            self.shared_upload_ctx.SetTarget(None);
            if !ok {
                return None;
            }
            let mut cache = self.icon_bitmaps.lock();
            // Keep only this cover's tiers: drop prescaled art of other tracks.
            let stem = key.rsplit_once(':').map(|(s, _)| s).unwrap_or(key);
            cache.retain(|k, _| {
                !k.starts_with("cover:art:")
                    || k.rsplit_once(':').map(|(s, _)| s) == Some(stem)
            });
            cache.insert(key.to_string(), target.clone());
            Some(target)
        }
    }

    pub fn clear_bitmap_cache(&self) {
        self.icon_bitmaps.lock().clear();
    }

    /// Prunes stale dynamic `tray:*` GPU bitmaps whose HICON handle is no longer present,
    /// preventing unbounded VRAM growth across multi-day uptime. Returns number evicted.
    pub fn prune_stale_tray_bitmaps(&self, active_tray_keys: &std::collections::HashSet<String>) -> usize {
        let mut map = self.icon_bitmaps.lock();
        let before = map.len();
        map.retain(|k, _| !k.starts_with("tray:") || active_tray_keys.contains(k));
        before.saturating_sub(map.len())
    }

    pub fn cached_bitmap_count(&self) -> usize {
        self.icon_bitmaps.lock().len()
    }

    pub fn commit_composition(&self) {
        unsafe {
            let _ = self.dcomp_device.Commit();
        }
    }

    pub fn trim_gpu_memory(&self) {
        unsafe {
            if let Ok(dev3) = self.dxgi_device.cast::<IDXGIDevice3>() {
                dev3.Trim();
            }
        }
    }
}
