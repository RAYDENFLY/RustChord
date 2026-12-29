#![cfg(windows)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, GetDC, GetDeviceCaps, GetMonitorInfoW, LOGPIXELSX,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ReleaseDC, SetWindowRgn,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, FindWindowW, GWLP_WNDPROC, GetClientRect, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTLEFT,
    HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IDC_ARROW, IsIconic, IsZoomed, LoadCursorW, MA_ACTIVATE,
    NCCALCSIZE_PARAMS, PostMessageW, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW,
    SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_EXITSIZEMOVE,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCLBUTTONDOWN,
    WM_SIZE, WNDPROC, WS_CAPTION, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::{PCSTR, w};

static MAIN_HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static MINI_ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static MINI_HWND_RAW: AtomicIsize = AtomicIsize::new(0);

pub fn clear_main_hwnd() {
    MAIN_HWND_RAW.store(0, Ordering::Relaxed);
}

pub fn find_and_store_main_hwnd() -> Option<HWND> {
    let hwnd = unsafe { FindWindowW(None, w!("RustCord")) }.ok()?;
    if hwnd.0.is_null() {
        return None;
    }
    MAIN_HWND_RAW.store(hwnd.0 as isize, Ordering::Relaxed);
    Some(hwnd)
}

pub fn main_hwnd() -> Option<HWND> {
    let raw = MAIN_HWND_RAW.load(Ordering::Relaxed);
    if raw != 0 {
        Some(HWND(raw as *mut c_void))
    } else {
        find_and_store_main_hwnd()
    }
}

pub fn find_mini_hwnd() -> Option<HWND> {
    let hwnd = unsafe { FindWindowW(None, w!("RustCord Mini")) }.ok()?;
    if hwnd.0.is_null() { None } else { Some(hwnd) }
}

pub fn apply_mini_round_region(hwnd: HWND) {
    unsafe {
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_ok() {
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);
            let hdc = GetDC(Some(hwnd));
            let dpi = if !hdc.is_invalid() {
                let d = GetDeviceCaps(Some(hdc), LOGPIXELSX);
                let _ = ReleaseDC(Some(hwnd), hdc);
                if d > 0 { d } else { 96 }
            } else {
                96
            };
            let diameter = ((16.0_f32 * (dpi as f32 / 96.0)).round() as i32).max(16) * 2;
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, diameter, diameter);
            if !rgn.is_invalid() {
                // SetWindowRgn takes ownership of rgn on success.
                let _ = SetWindowRgn(hwnd, Some(rgn), true);
            }
        }
    }
}

unsafe extern "system" fn mini_frameless_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCALCSIZE && wparam.0 != 0 {
        return LRESULT(0);
    }
    if msg == WM_NCACTIVATE {
        return LRESULT(1);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_ACTIVATE as isize);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_ACTIVATE as isize);
    }
    if msg == WM_SIZE {
        apply_mini_round_region(hwnd);
    }
    let orig_raw = MINI_ORIG_WNDPROC.load(Ordering::Relaxed);
    if orig_raw != 0 {
        let orig: WNDPROC = unsafe { std::mem::transmute(orig_raw) };
        return unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) };
    }
    LRESULT(0)
}

pub fn configure_mini_frameless_window(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, windows::Win32::UI::WindowsAndMessaging::GWL_STYLE);
        let new_style = (style
            | (WS_CAPTION.0 as isize)
            | (WS_THICKFRAME.0 as isize)
            | (WS_SYSMENU.0 as isize))
            & !(WS_MAXIMIZEBOX.0 as isize)
            & !(WS_MINIMIZEBOX.0 as isize);
        if new_style != style {
            SetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWL_STYLE,
                new_style,
            );
        }
        let prev_hwnd = MINI_HWND_RAW.swap(hwnd.0 as isize, Ordering::Relaxed);
        let cur_proc = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        let target_proc = mini_frameless_wndproc as *const () as isize;
        if cur_proc != target_proc || prev_hwnd != hwnd.0 as isize {
            let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, target_proc);
            if prev != target_proc {
                MINI_ORIG_WNDPROC.store(prev, Ordering::Relaxed);
            }
        }
        // Apply Windows 11 rounded corners via DWM (DWMWA_WINDOW_CORNER_PREFERENCE = 33, DWMWCP_ROUND = 2)
        if let Ok(dwm) = LoadLibraryW(w!("dwmapi.dll"))
            && let Some(proc_addr) =
                GetProcAddress(dwm, PCSTR(c"DwmSetWindowAttribute".as_ptr() as *const u8))
        {
            type DwmSetWindowAttributeFn =
                unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;
            let func: DwmSetWindowAttributeFn = std::mem::transmute(proc_addr);
            let corner_pref: u32 = 2; // DWMWCP_ROUND
            let _ = func(hwnd, 33, (&corner_pref as *const u32).cast::<c_void>(), 4);
        }
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        apply_mini_round_region(hwnd);
    }
}

pub fn start_mini_drag() {
    if let Some(hwnd) = find_mini_hwnd() {
        tracing::debug!(target: "rustcord::mini", "start_mini_drag triggered after >4px movement");
        unsafe {
            let _ = ReleaseCapture();
            SendMessageW(
                hwnd,
                WM_NCLBUTTONDOWN,
                Some(WPARAM(HTCAPTION as usize)),
                Some(LPARAM(0)),
            );
        }
    }
}

pub fn start_mini_resize(dir: &str) {
    let ht = match dir {
        "top" => HTTOP,
        "bottom" => HTBOTTOM,
        "left" => HTLEFT,
        "right" => HTRIGHT,
        "top-left" => HTTOPLEFT,
        "top-right" => HTTOPRIGHT,
        "bottom-left" => HTBOTTOMLEFT,
        "bottom-right" => HTBOTTOMRIGHT,
        _ => return,
    };
    if let Some(hwnd) = find_mini_hwnd() {
        unsafe {
            let _ = ReleaseCapture();
            SendMessageW(
                hwnd,
                WM_NCLBUTTONDOWN,
                Some(WPARAM(ht as usize)),
                Some(LPARAM(0)),
            );
        }
    }
}

pub fn configure_frameless_window(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, windows::Win32::UI::WindowsAndMessaging::GWL_STYLE);
        let new_style = style
            | (WS_CAPTION.0 as isize)
            | (WS_THICKFRAME.0 as isize)
            | (WS_MAXIMIZEBOX.0 as isize)
            | (WS_MINIMIZEBOX.0 as isize)
            | (WS_SYSMENU.0 as isize);
        if new_style != style {
            SetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWL_STYLE,
                new_style,
            );
        }

        let cur_proc = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        let target_proc = frameless_wndproc as *const () as isize;
        if cur_proc != target_proc {
            let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, target_proc);
            if prev != target_proc {
                ORIG_WNDPROC.store(prev, Ordering::Relaxed);
            }
        }

        // Enable native Windows 11 rounded corners + shadow (DWMWA_WINDOW_CORNER_PREFERENCE = 33, DWMWCP_ROUND = 2)
        if let Ok(dwm) = LoadLibraryW(w!("dwmapi.dll")) {
            let name = PCSTR(c"DwmSetWindowAttribute".as_ptr().cast());
            if let Some(proc_addr) = GetProcAddress(dwm, name) {
                type DwmSetAttrFn = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;
                let func: DwmSetAttrFn = std::mem::transmute(proc_addr);
                let round_pref: u32 = 2;
                let _ = func(
                    hwnd,
                    33,
                    (&round_pref as *const u32).cast::<c_void>(),
                    std::mem::size_of::<u32>() as u32,
                );
            }
        }

        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

unsafe extern "system" fn frameless_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCALCSIZE && wparam.0 != 0 {
        unsafe {
            if IsZoomed(hwnd).as_bool() {
                let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(monitor, &mut mi).as_bool() {
                    let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    params.rgrc[0] = RECT {
                        left: mi.rcWork.left,
                        top: mi.rcWork.top,
                        right: mi.rcWork.right,
                        bottom: mi.rcWork.bottom,
                    };
                }
            }
        }
        return LRESULT(0);
    }
    if msg == WM_NCACTIVATE {
        return LRESULT(1);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_ACTIVATE as isize);
    }
    if msg == WM_NCHITTEST {
        unsafe {
            if !IsZoomed(hwnd).as_bool() {
                let mut rc = RECT::default();
                if GetWindowRect(hwnd, &mut rc).is_ok() {
                    let hdc = GetDC(Some(hwnd));
                    let dpi = if !hdc.is_invalid() {
                        let d = GetDeviceCaps(Some(hdc), LOGPIXELSX);
                        let _ = ReleaseDC(Some(hwnd), hdc);
                        if d > 0 { d as f32 } else { 96.0 }
                    } else {
                        96.0
                    };
                    let scale = dpi / 96.0;
                    let border = (6.0 * scale).round().max(5.0) as i32;
                    let corner = (10.0 * scale).round().max(8.0) as i32;
                    let x = (lparam.0 & 0xffff) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                    let on_left_edge = x >= rc.left && x < rc.left + border;
                    let on_right_edge = x <= rc.right && x > rc.right - border;
                    let on_top_edge = y >= rc.top && y < rc.top + border;
                    let on_bottom_edge = y <= rc.bottom && y > rc.bottom - border;
                    let in_left_corner = x >= rc.left && x < rc.left + corner;
                    let in_right_corner = x <= rc.right && x > rc.right - corner;
                    let in_top_corner = y >= rc.top && y < rc.top + corner;
                    let in_bottom_corner = y <= rc.bottom && y > rc.bottom - corner;
                    let ht = if (on_top_edge || on_left_edge) && in_top_corner && in_left_corner {
                        Some(HTTOPLEFT)
                    } else if (on_top_edge || on_right_edge) && in_top_corner && in_right_corner {
                        Some(HTTOPRIGHT)
                    } else if (on_bottom_edge || on_left_edge) && in_bottom_corner && in_left_corner
                    {
                        Some(HTBOTTOMLEFT)
                    } else if (on_bottom_edge || on_right_edge)
                        && in_bottom_corner
                        && in_right_corner
                    {
                        Some(HTBOTTOMRIGHT)
                    } else if on_top_edge {
                        Some(HTTOP)
                    } else if on_bottom_edge {
                        Some(HTBOTTOM)
                    } else if on_left_edge {
                        Some(HTLEFT)
                    } else if on_right_edge {
                        Some(HTRIGHT)
                    } else {
                        None
                    };
                    if let Some(hit) = ht {
                        return LRESULT(hit as isize);
                    }
                }
            }
        }
    }
    if msg == WM_EXITSIZEMOVE {
        unsafe {
            let _ = ReleaseCapture();
            if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
                SetCursor(Some(arrow));
            }
        }
    }
    let orig_raw = ORIG_WNDPROC.load(Ordering::Relaxed);
    if orig_raw != 0 {
        let orig: WNDPROC = unsafe { std::mem::transmute(orig_raw) };
        return unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) };
    }
    LRESULT(0)
}

pub fn start_window_drag() {
    if let Some(hwnd) = main_hwnd() {
        unsafe {
            let _ = ReleaseCapture();
            SendMessageW(
                hwnd,
                WM_NCLBUTTONDOWN,
                Some(WPARAM(HTCAPTION as usize)),
                Some(LPARAM(0)),
            );
            let _ = ReleaseCapture();
            if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
                SetCursor(Some(arrow));
            }
            let _ = PostMessageW(Some(hwnd), WM_LBUTTONUP, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn start_window_resize(dir: &str) {
    let ht = match dir {
        "top" => HTTOP,
        "bottom" => HTBOTTOM,
        "left" => HTLEFT,
        "right" => HTRIGHT,
        "top-left" => HTTOPLEFT,
        "top-right" => HTTOPRIGHT,
        "bottom-left" => HTBOTTOMLEFT,
        "bottom-right" => HTBOTTOMRIGHT,
        _ => return,
    };
    if let Some(hwnd) = main_hwnd() {
        unsafe {
            let _ = ReleaseCapture();
            SendMessageW(
                hwnd,
                WM_NCLBUTTONDOWN,
                Some(WPARAM(ht as usize)),
                Some(LPARAM(0)),
            );
            let _ = ReleaseCapture();
            if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
                SetCursor(Some(arrow));
            }
            let _ = PostMessageW(Some(hwnd), WM_LBUTTONUP, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn minimize_window() {
    if let Some(hwnd) = main_hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
    }
}

pub fn restore_and_focus_main_window() {
    if let Some(hwnd) = main_hwnd() {
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

pub fn is_window_focused() -> bool {
    if let Some(hwnd) = main_hwnd() {
        unsafe { GetForegroundWindow() == hwnd }
    } else {
        true
    }
}

pub fn show_window_no_activate(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

struct HwndHandle(raw_window_handle::Win32WindowHandle);

impl raw_window_handle::HasWindowHandle for HwndHandle {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        Ok(unsafe {
            raw_window_handle::WindowHandle::borrow_raw(raw_window_handle::RawWindowHandle::Win32(
                self.0,
            ))
        })
    }
}

pub fn apply_window_vibrancy(mode: &str) -> String {
    let Some(hwnd) = main_hwnd() else {
        return "HWND utama belum ditemukan".to_string();
    };
    let Some(nz) = std::num::NonZeroIsize::new(hwnd.0 as isize) else {
        return "HWND tidak valid".to_string();
    };
    let handle = HwndHandle(raw_window_handle::Win32WindowHandle::new(nz));

    let _ = window_vibrancy::clear_mica(&handle);
    let _ = window_vibrancy::clear_acrylic(&handle);

    match mode {
        "mica" => match window_vibrancy::apply_mica(&handle, Some(true)) {
            Ok(()) => "Mica aktif (dark)".to_string(),
            Err(e) => {
                tracing::warn!(target: "rustcord::vibrancy", error = %e, "apply_mica failed");
                format!("Mica gagal: {e}")
            }
        },
        "acrylic" => match window_vibrancy::apply_acrylic(&handle, Some((14, 10, 14, 140))) {
            Ok(()) => "Acrylic aktif".to_string(),
            Err(e) => {
                tracing::warn!(target: "rustcord::vibrancy", error = %e, "apply_acrylic failed");
                format!("Acrylic gagal: {e}")
            }
        },
        _ => "Mati (solid)".to_string(),
    }
}

pub fn main_window_dpi() -> u32 {
    let Some(hwnd) = main_hwnd() else {
        return 96;
    };
    unsafe {
        let hdc = GetDC(Some(hwnd));
        if !hdc.is_invalid() {
            let d = GetDeviceCaps(Some(hdc), LOGPIXELSX);
            let _ = ReleaseDC(Some(hwnd), hdc);
            if d > 0 {
                return d as u32;
            }
        }
    }
    96
}
