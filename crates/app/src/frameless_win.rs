#![cfg(windows)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, FindWindowW, GWLP_WNDPROC, GetForegroundWindow, GetWindowLongPtrW, HTBOTTOM,
    HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    IsZoomed, NCCALCSIZE_PARAMS, SW_MINIMIZE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCLBUTTONDOWN, WNDPROC, WS_CAPTION, WS_MAXIMIZEBOX,
    WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::{PCSTR, w};

static MAIN_HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);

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
    }
}

pub fn start_mini_drag() {
    if let Some(hwnd) = find_mini_hwnd() {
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

        if ORIG_WNDPROC.load(Ordering::Relaxed) == 0 {
            let prev =
                SetWindowLongPtrW(hwnd, GWLP_WNDPROC, frameless_wndproc as *const () as isize);
            ORIG_WNDPROC.store(prev, Ordering::Relaxed);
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

pub fn is_window_focused() -> bool {
    if let Some(hwnd) = main_hwnd() {
        unsafe { GetForegroundWindow() == hwnd }
    } else {
        true
    }
}
