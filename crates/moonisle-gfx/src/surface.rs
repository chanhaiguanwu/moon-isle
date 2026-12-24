use crate::canvas::GlassCanvas;
use crate::device::GpuDevice;
use anyhow::{anyhow, Context, Result};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::{Arc, Once};
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1SolidColorBrush, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
};
use windows::Win32::Graphics::DirectComposition::{IDCompositionTarget, IDCompositionVisual};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_MOUSEHWHEEL: u32 = 0x020E;
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowThreadProcessId, LoadCursorW, RegisterClassExW,
    SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    ShowWindowAsync, CS_DBLCLKS, GWLP_USERDATA, GWL_EXSTYLE, HWND_BOTTOM, HWND_NOTOPMOST,
    HWND_TOP, HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE,
    WINDOW_EX_STYLE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DROPFILES, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_USER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
const HTTRANSPARENT: isize = -1;

pub const WM_APP_TRAY: u32 = WM_USER + 0x42;
pub const WM_APP_WAKE: u32 = WM_USER + 0x43;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone)]
pub enum WindowEvent {
    PointerMove { x: f32, y: f32 },
    PointerLeave,
    PointerDown { x: f32, y: f32, button: MouseButton },
    PointerUp { x: f32, y: f32, button: MouseButton },
    DoubleClick { x: f32, y: f32 },
    Wheel { x: f32, y: f32, delta: i16 },
    HWheel { x: f32, y: f32, delta: i16 },
    KeyDown { vk: u16 },
    Char { ch: char },
    DroppedFiles(Vec<String>),
    Deactivated,
    CloseRequested,
    TrayClick { right: bool },
}

#[derive(Debug, Clone, Copy)]
pub struct WindowSpec {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub topmost: bool,
    pub no_activate: bool,
    pub accept_drops: bool,
    pub desktop_layer: bool,
}

struct WindowSink {
    queue: Arc<Mutex<VecDeque<WindowEvent>>>,
    dpi_scale: f32,
    tracking_leave: bool,
    click_through: bool,
}

#[repr(C)]
struct AccentPolicy {
    accent_state: i32,
    accent_flags: i32,
    gradient_color: u32,
    animation_id: i32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: i32,
    pv_data: *mut AccentPolicy,
    cb_data: usize,
}

type FnSetWindowCompositionAttribute =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

fn register_class() -> Vec<u16> {
    static INIT: Once = Once::new();
    let cls: Vec<u16> = "MacDeskRS_ComposedSurface\0".encode_utf16().collect();
    INIT.call_once(|| unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
    cls
}

fn low_word_i16(v: isize) -> i16 {
    (v & 0xFFFF) as u16 as i16
}

fn high_word_i16(v: isize) -> i16 {
    ((v >> 16) & 0xFFFF) as u16 as i16
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowSink;
        if !ptr.is_null() {
            let sink = &mut *ptr;
            let scale = sink.dpi_scale.max(0.5);
            let push = |ev: WindowEvent| {
                let mut q = sink.queue.lock();
                if q.len() < 256 {
                    q.push_back(ev);
                }
            };

            match msg {
                WM_NCHITTEST => {
                    if sink.click_through {
                        return LRESULT(HTTRANSPARENT);
                    }
                }
                WM_MOUSEMOVE => {
                    if !sink.tracking_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        sink.tracking_leave = true;
                    }
                    let x = low_word_i16(lparam.0) as f32 / scale;
                    let y = high_word_i16(lparam.0) as f32 / scale;
                    push(WindowEvent::PointerMove { x, y });
                    return LRESULT(0);
                }
                WM_MOUSELEAVE => {
                    sink.tracking_leave = false;
                    push(WindowEvent::PointerLeave);
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    let x = low_word_i16(lparam.0) as f32 / scale;
                    let y = high_word_i16(lparam.0) as f32 / scale;
                    if (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & (WS_EX_NOACTIVATE.0 as isize)) == 0 {
                        let _ = SetFocus(Some(hwnd));
                    }
                    push(WindowEvent::PointerDown {
                        x,
                        y,
                        button: MouseButton::Left,
                    });
                    return LRESULT(0);
                }
                WM_LBUTTONUP => {
                    let x = low_word_i16(lparam.0) as f32 / scale;
                    let y = high_word_i16(lparam.0) as f32 / scale;
                    push(WindowEvent::PointerUp {
                        x,
                        y,
                        button: MouseButton::Left,
                    });
                    return LRESULT(0);
                }
                WM_RBUTTONDOWN => {
                    let x = low_word_i16(lparam.0) as f32 / scale;
                    let y = high_word_i16(lparam.0) as f32 / scale;
                    push(WindowEvent::PointerDown {
                        x,
                        y,
                        button: MouseButton::Right,
                    });
                    return LRESULT(0);
                }
                WM_RBUTTONUP => {
                    let x = low_word_i16(lparam.0) as f32 / scale;
                    let y = high_word_i16(lparam.0) as f32 / scale;
                    push(WindowEvent::PointerUp {
                        x,
                        y,
                        button: MouseButton::Right,
                    });
                    return LRESULT(0);
                }
                WM_MBUTTONDOWN => {
                    let x = low_word_i16(lparam.0) as f32 / scale;
                    let y = high_word_i16(lparam.0) as f32 / scale;
                    push(WindowEvent::PointerDown {
                        x,
                        y,
                        button: MouseButton::Middle,
                    });
                    return LRESULT(0);
                }
                WM_LBUTTONDBLCLK => {
                    let x = low_word_i16(lparam.0) as f32 / scale;
                    let y = high_word_i16(lparam.0) as f32 / scale;
                    push(WindowEvent::DoubleClick { x, y });
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    let delta = high_word_i16(wparam.0 as isize);
                    let mut pt = POINT {
                        x: low_word_i16(lparam.0) as i32,
                        y: high_word_i16(lparam.0) as i32,
                    };
                    let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
                    push(WindowEvent::Wheel {
                        x: pt.x as f32 / scale,
                        y: pt.y as f32 / scale,
                        delta,
                    });
                    return LRESULT(0);
                }
                WM_MOUSEHWHEEL => {
                    let delta = high_word_i16(wparam.0 as isize);
                    let mut pt = POINT {
                        x: low_word_i16(lparam.0) as i32,
                        y: high_word_i16(lparam.0) as i32,
                    };
                    let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
                    push(WindowEvent::HWheel {
                        x: pt.x as f32 / scale,
                        y: pt.y as f32 / scale,
                        delta,
                    });
                    return LRESULT(0);
                }
                WM_KEYDOWN => {
                    let vk = (wparam.0 & 0xFFFF) as u16;
                    // Let IME process composition keys (VK_PROCESSKEY = 0xE5) through DefWindowProcW
                    // so Chinese / CJK input methods commit characters cleanly via WM_CHAR.
                    if vk == 0xE5 {
                        return DefWindowProcW(hwnd, msg, wparam, lparam);
                    }
                    push(WindowEvent::KeyDown { vk });
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                WM_CHAR => {
                    if let Some(ch) = char::from_u32((wparam.0 & 0xFFFF) as u32) {
                        push(WindowEvent::Char { ch });
                    }
                    return LRESULT(0);
                }
                WM_DROPFILES => {
                    let hdrop = HDROP(wparam.0 as *mut _);
                    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
                    let mut paths = Vec::with_capacity(count as usize);
                    for i in 0..count {
                        let len = DragQueryFileW(hdrop, i, None);
                        if len > 0 {
                            let mut buf = vec![0u16; (len + 1) as usize];
                            DragQueryFileW(hdrop, i, Some(&mut buf));
                            let s = String::from_utf16_lossy(&buf[..len as usize]);
                            if !s.is_empty() {
                                paths.push(s);
                            }
                        }
                    }
                    DragFinish(hdrop);
                    if !paths.is_empty() {
                        push(WindowEvent::DroppedFiles(paths));
                    }
                    return LRESULT(0);
                }
                WM_ACTIVATE => {
                    if (wparam.0 & 0xFFFF) == 0 {
                        push(WindowEvent::Deactivated);
                    }
                }
                WM_CLOSE => {
                    push(WindowEvent::CloseRequested);
                    return LRESULT(0);
                }
                WM_APP_TRAY => {
                    let sub = (lparam.0 & 0xFFFF) as u32;
                    if sub == WM_RBUTTONUP {
                        push(WindowEvent::TrayClick { right: true });
                    } else if sub == WM_LBUTTONUP || sub == WM_LBUTTONDBLCLK {
                        push(WindowEvent::TrayClick { right: false });
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

struct SwapChainState {
    swap_chain: IDXGISwapChain1,
    dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    d2d_ctx: ID2D1DeviceContext,
    solid_brush: ID2D1SolidColorBrush,
    _target_bmp: ID2D1Bitmap1,
    phys_w: u32,
    phys_h: u32,
}

/// A hardware-accelerated, per-pixel transparent DirectComposition Win32 window.
/// Hidden windows drop their SwapChain so VRAM & RAM stay ultra-low (15-35 MB total).
pub struct ComposedWindow {
    hwnd: HWND,
    sink_ptr: *mut WindowSink,
    events: Arc<Mutex<VecDeque<WindowEvent>>>,
    pub x: i32,
    pub y: i32,
    pub width: i32,  // logical DIP
    pub height: i32, // logical DIP
    pub dpi_scale: f32,
    pub visible: bool,
    pub click_through: bool,
    topmost: bool,
    no_activate: bool,
    desktop_layer: bool,
    swap: Option<SwapChainState>,
}

impl ComposedWindow {
    pub fn new(title: &str, spec: WindowSpec) -> Result<Self> {
        let cls = register_class();
        let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        // CRITICAL: WS_EX_LAYERED MUST be combined with WS_EX_NOREDIRECTIONBITMAP so toggling
        // WS_EX_TRANSPARENT achieves true cross-process click-through on Windows 10/11!
        let mut ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TOOLWINDOW;
        if spec.topmost {
            ex |= WS_EX_TOPMOST;
        }
        if spec.no_activate {
            ex |= WS_EX_NOACTIVATE;
        }

        let events = Arc::new(Mutex::new(VecDeque::with_capacity(64)));
        let sink = Box::new(WindowSink {
            queue: events.clone(),
            dpi_scale: 1.0,
            tracking_leave: false,
            click_through: false,
        });
        let sink_ptr = Box::into_raw(sink);

        let hwnd = unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            CreateWindowExW(
                ex,
                PCWSTR(cls.as_ptr()),
                PCWSTR(w_title.as_ptr()),
                WS_POPUP,
                spec.x,
                spec.y,
                spec.width.max(16),
                spec.height.max(16),
                None,
                None,
                Some(hinst),
                None,
            )
            .context("CreateWindowExW")?
        };

        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi_scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };
        unsafe {
            (*sink_ptr).dpi_scale = dpi_scale;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, sink_ptr as isize);
            // CRITICAL on Win10/11: initialize layered alpha to 255 so WS_EX_LAYERED + WS_EX_NOREDIRECTIONBITMAP
            // renders at full DirectComposition per-pixel alpha while supporting cross-process WS_EX_TRANSPARENT click-through!
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            if spec.accept_drops {
                DragAcceptFiles(hwnd, true);
            }
            // Adjust initial physical size for DPI
            let pw = ((spec.width as f32) * dpi_scale).round().max(16.0) as i32;
            let ph = ((spec.height as f32) * dpi_scale).round().max(16.0) as i32;
            let _ = SetWindowPos(hwnd, None, spec.x, spec.y, pw, ph, SWP_NOZORDER | SWP_NOACTIVATE);
        }

        Ok(Self {
            hwnd,
            sink_ptr,
            events,
            x: spec.x,
            y: spec.y,
            width: spec.width.max(16),
            height: spec.height.max(16),
            dpi_scale,
            visible: false,
            click_through: false,
            topmost: spec.topmost,
            no_activate: spec.no_activate,
            desktop_layer: spec.desktop_layer,
            swap: None,
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn hwnd_isize(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// Reliably acquire Windows foreground & keyboard focus across the foreground-lock boundary.
    pub fn focus_for_input(&mut self) {
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            if (style & (WS_EX_NOACTIVATE.0 as isize)) != 0 {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, style & !(WS_EX_NOACTIVATE.0 as isize));
            }
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let fg = GetForegroundWindow();
            let fg_tid = if !fg.is_invalid() {
                GetWindowThreadProcessId(fg, None)
            } else {
                0
            };
            let cur_tid = GetCurrentThreadId();
            let attached = if fg_tid != 0 && fg_tid != cur_tid {
                AttachThreadInput(cur_tid, fg_tid, true).as_bool()
            } else {
                false
            };
            let _ = BringWindowToTop(self.hwnd);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
            if attached {
                let _ = AttachThreadInput(cur_tid, fg_tid, false);
            }
        }
        self.no_activate = false;
    }

    /// Temporarily allow this normally passive overlay to receive launchpad input.
    pub fn activate_for_input(&mut self) {
        self.focus_for_input();
    }

    /// Restore the passive overlay style after the launchpad closes.
    pub fn restore_no_activate(&mut self) {
        if self.no_activate { return; }
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
        }
        self.no_activate = true;
    }

    pub fn drain_events(&self) -> Vec<WindowEvent> {
        let mut q = self.events.lock();
        q.drain(..).collect()
    }

    pub fn set_bounds(&mut self, x: i32, y: i32, logical_w: i32, logical_h: i32) {
        let logical_w = logical_w.max(16);
        let logical_h = logical_h.max(16);
        let size_changed = logical_w != self.width || logical_h != self.height;
        let pos_changed = x != self.x || y != self.y;
        self.x = x;
        self.y = y;
        self.width = logical_w;
        self.height = logical_h;

        if !size_changed && !pos_changed {
            return;
        }
        let pw = ((logical_w as f32) * self.dpi_scale).round().max(16.0) as i32;
        let ph = ((logical_h as f32) * self.dpi_scale).round().max(16.0) as i32;
        unsafe {
            let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
            if !size_changed {
                flags |= SWP_NOSIZE;
            }
            if !pos_changed {
                flags |= SWP_NOMOVE;
            }
            let _ = SetWindowPos(self.hwnd, None, x, y, pw, ph, flags);
        }
        if size_changed {
            // Resize swapchain buffers IN PLACE (without destroying IDCompositionTarget) -> ZERO flicker!
            let upw = pw as u32;
            let uph = ph as u32;
            let needs_resize = self
                .swap
                .as_ref()
                .is_some_and(|sc| sc.phys_w != upw || sc.phys_h != uph);
            if needs_resize {
                self.resize_swapchain_in_place(upw, uph);
            }
        }
    }

    fn resize_swapchain_in_place(&mut self, phys_w: u32, phys_h: u32) {
        let Some(sc) = self.swap.take() else {
            return;
        };
        unsafe {
            sc.d2d_ctx.SetTarget(None);
            drop(sc._target_bmp);
            if sc
                .swap_chain
                .ResizeBuffers(2, phys_w, phys_h, DXGI_FORMAT_B8G8R8A8_UNORM, windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0))
                .is_ok()
            {
                if let Ok(surface) = sc.swap_chain.GetBuffer::<IDXGISurface>(0) {
                    let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0 * self.dpi_scale,
                        dpiY: 96.0 * self.dpi_scale,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                        ..Default::default()
                    };
                    if let Ok(new_bmp) = sc
                        .d2d_ctx
                        .CreateBitmapFromDxgiSurface(&surface, Some(&bmp_props))
                    {
                        sc.d2d_ctx.SetTarget(&new_bmp);
                        sc.d2d_ctx.SetDpi(96.0 * self.dpi_scale, 96.0 * self.dpi_scale);
                        self.swap = Some(SwapChainState {
                            swap_chain: sc.swap_chain,
                            dcomp_target: sc.dcomp_target,
                            _dcomp_visual: sc._dcomp_visual,
                            d2d_ctx: sc.d2d_ctx,
                            solid_brush: sc.solid_brush,
                            _target_bmp: new_bmp,
                            phys_w,
                            phys_h,
                        });
                        return;
                    }
                }
            }
        }
        // Fallback: will re-initialize cleanly on next render
        self.swap = None;
    }

    pub fn show(&mut self) {
        if self.visible {
            return;
        }
        self.visible = true;
        unsafe {
            let z = if self.desktop_layer {
                HWND_BOTTOM
            } else if self.topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };
            let mut flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
            if self.no_activate {
                flags |= SWP_NOACTIVATE;
            }
            let _ = SetWindowPos(self.hwnd, Some(z), 0, 0, 0, 0, flags);
            let _ = ShowWindow(
                self.hwnd,
                if self.no_activate {
                    SW_SHOWNOACTIVATE
                } else {
                    SW_SHOW
                },
            );
        }
    }

    /// Reliably restores and raises an interactive window to the top of the Z-order & foreground
    /// even when `self.visible` was already `true` behind another application window!
    pub fn bring_to_front(&mut self) {
        self.visible = true;
        unsafe {
            let z = if self.topmost { HWND_TOPMOST } else { HWND_TOP };
            let _ = ShowWindowAsync(self.hwnd, SW_RESTORE);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetWindowPos(
                self.hwnd,
                Some(z),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            let _ = BringWindowToTop(self.hwnd);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn show_below(&mut self, anchor_hwnd: HWND) {
        self.visible = true;
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(anchor_hwnd),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
    }

    pub fn hide_keep_swapchain(&mut self) {
        if self.visible {
            self.visible = false;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn hide_and_release(&mut self) {
        if self.visible {
            self.visible = false;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        // Release GPU swapchain immediately so hidden popovers consume 0 VRAM!
        self.swap = None;
    }

    pub fn set_click_through(&mut self, enabled: bool) {
        if self.click_through == enabled {
            return;
        }
        self.click_through = enabled;
        unsafe {
            if !self.sink_ptr.is_null() {
                (*self.sink_ptr).click_through = enabled;
            }
            let cur = WINDOW_EX_STYLE(GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32);
            let next = if enabled {
                cur | WS_EX_LAYERED | WS_EX_TRANSPARENT
            } else {
                WINDOW_EX_STYLE((cur.0 | WS_EX_LAYERED.0) & !WS_EX_TRANSPARENT.0)
            };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next.0 as isize);
        }
    }

    /// Enables or disables Win10/11 native DWM blur-behind (`SetWindowCompositionAttribute`).
    pub fn set_native_blur(&self, enable: bool, dark: bool) {
        unsafe {
            let dll: Vec<u16> = "user32.dll\0".encode_utf16().collect();
            let Ok(hmod) = LoadLibraryW(PCWSTR(dll.as_ptr())) else {
                return;
            };
            let Some(proc) = GetProcAddress(hmod, PCSTR(b"SetWindowCompositionAttribute\0".as_ptr()))
            else {
                return;
            };
            let func: FnSetWindowCompositionAttribute = std::mem::transmute(proc);
            let mut policy = AccentPolicy {
                accent_state: if enable { 3 } else { 0 }, // ACCENT_ENABLE_BLURBEHIND = 3
                accent_flags: 2,
                gradient_color: if dark { 0x661C1C22 } else { 0x66F6F7FC },
                animation_id: 0,
            };
            let mut data = WindowCompositionAttribData {
                attrib: 19, // WCA_ACCENT_POLICY
                pv_data: &mut policy,
                cb_data: std::mem::size_of::<AccentPolicy>(),
            };
            func(self.hwnd, &mut data);
        }
    }

    fn ensure_swapchain(&mut self, gpu: &GpuDevice) -> Result<()> {
        let phys_w = ((self.width as f32) * self.dpi_scale).round().max(16.0) as u32;
        let phys_h = ((self.height as f32) * self.dpi_scale).round().max(16.0) as u32;

        if let Some(ref sc) = self.swap {
            if sc.phys_w == phys_w && sc.phys_h == phys_h {
                return Ok(());
            }
        }

        unsafe {
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: phys_w,
                Height: phys_h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };

            let swap_chain = gpu
                .dxgi_factory
                .CreateSwapChainForComposition(&gpu.dxgi_device, &desc, None)
                .context("CreateSwapChainForComposition")?;

            // Use topmost=false so Windows DWM live thumbnails (DwmRegisterThumbnail) compose
            // crisply ABOVE our DirectComposition card frame instead of being hidden behind it!
            let dcomp_target = gpu
                .dcomp_device
                .CreateTargetForHwnd(self.hwnd, false)
                .context("CreateTargetForHwnd")?;
            let dcomp_visual = gpu.dcomp_device.CreateVisual().context("CreateVisual")?;
            dcomp_visual.SetContent(&swap_chain)?;
            dcomp_target.SetRoot(&dcomp_visual)?;

            let d2d_ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let surface: IDXGISurface = swap_chain.GetBuffer(0)?;
            let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * self.dpi_scale,
                dpiY: 96.0 * self.dpi_scale,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let target_bmp = d2d_ctx.CreateBitmapFromDxgiSurface(&surface, Some(&bmp_props))?;
            d2d_ctx.SetTarget(&target_bmp);
            d2d_ctx.SetDpi(96.0 * self.dpi_scale, 96.0 * self.dpi_scale);
            d2d_ctx.SetTextAntialiasMode(
                windows::Win32::Graphics::Direct2D::D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
            );
            let solid_brush = d2d_ctx.CreateSolidColorBrush(
                &windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
                None,
            )?;

            self.swap = Some(SwapChainState {
                swap_chain,
                dcomp_target,
                _dcomp_visual: dcomp_visual,
                d2d_ctx,
                solid_brush,
                _target_bmp: target_bmp,
                phys_w,
                phys_h,
            });
            Ok(())
        }
    }

    /// Renders a frame onto this DirectComposition window via Direct2D 1.1 + DirectWrite.
    pub fn render<F>(&mut self, gpu: &GpuDevice, draw_fn: F) -> Result<()>
    where
        F: FnOnce(&mut GlassCanvas<'_>),
    {
        if !self.visible {
            return Ok(());
        }
        self.ensure_swapchain(gpu)?;
        let sc = self.swap.as_ref().ok_or_else(|| anyhow!("missing swapchain"))?;
        unsafe {
            sc.d2d_ctx.BeginDraw();
            let mut canvas = GlassCanvas::new(
                gpu,
                &sc.d2d_ctx,
                &sc.solid_brush,
                self.width as f32,
                self.height as f32,
            );
            canvas.clear_transparent();
            draw_fn(&mut canvas);
            let end_res = sc.d2d_ctx.EndDraw(None, None);
            if end_res.is_err() {
                self.swap = None;
                return Ok(());
            }
            let _ = sc.swap_chain.Present(0, DXGI_PRESENT(0));
            // Do NOT call dcomp_target.SetRoot() on every frame — SetRoot is already bound once
            // in ensure_swapchain(); re-attaching it per frame causes DWM flickering!
        }
        Ok(())
    }

    /// Re-asserts TOPMOST Z-order without activating or stealing focus (keeps Dynamic Island above other topmost bars).
    pub fn bring_to_topmost(&self) {
        if !self.visible {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn screen_rect(&self) -> RECT {
        RECT {
            left: self.x,
            top: self.y,
            right: self.x + ((self.width as f32) * self.dpi_scale).round() as i32,
            bottom: self.y + ((self.height as f32) * self.dpi_scale).round() as i32,
        }
    }
}

impl Drop for ComposedWindow {
    fn drop(&mut self) {
        self.swap = None;
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            if !self.sink_ptr.is_null() {
                drop(Box::from_raw(self.sink_ptr));
            }
        }
    }
}
