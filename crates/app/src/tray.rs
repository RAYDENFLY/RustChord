#![cfg(windows)]

use std::sync::{Arc, Mutex};
use std::thread;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, HICON, LoadIconW, MF_CHECKED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TrackPopupMenu, WM_APP,
    WM_CLOSE, WM_DESTROY, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};
use windows::core::w;

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_TRAY_UPDATE: u32 = WM_APP + 2;

const CMD_PLAY_PAUSE: usize = 1001;
const CMD_NEXT: usize = 1002;
const CMD_PREV: usize = 1003;
const CMD_OPEN_MAIN: usize = 1004;
const CMD_OPEN_MINI: usize = 1005;
const CMD_TOGGLE_BG: usize = 1006;
const CMD_TOGGLE_STYLE: usize = 1007;
const CMD_QUIT: usize = 1008;

const HK_PLAY_PAUSE: i32 = 1;
const HK_NEXT: i32 = 2;
const HK_PREV: i32 = 3;
const HK_TOGGLE_MINI: i32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    PlayPause,
    Next,
    Prev,
    OpenMain,
    OpenMini,
    ToggleMini,
    ToggleBackgroundMode,
    ToggleUiStyle,
    Quit,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayStateSnapshot {
    pub tooltip: String,
    pub track_label: String,
    pub is_playing: bool,
    pub background_mode: bool,
    pub is_clean_style: bool,
    pub hotkeys_enabled: bool,
}

struct SharedTrayState {
    snapshot: TrayStateSnapshot,
    pending_balloon: Option<(String, String)>,
    hotkeys_registered: bool,
    on_command: Arc<dyn Fn(TrayCommand) + Send + Sync>,
}

#[derive(Clone)]
pub struct TrayHandle {
    hwnd_raw: Arc<Mutex<isize>>,
    shared: Arc<Mutex<SharedTrayState>>,
}

impl TrayHandle {
    pub fn spawn<F>(initial: TrayStateSnapshot, on_command: F) -> Self
    where
        F: Fn(TrayCommand) + Send + Sync + 'static,
    {
        let hwnd_raw = Arc::new(Mutex::new(0isize));
        let shared = Arc::new(Mutex::new(SharedTrayState {
            snapshot: initial,
            pending_balloon: None,
            hotkeys_registered: false,
            on_command: Arc::new(on_command),
        }));
        let hwnd_clone = Arc::clone(&hwnd_raw);
        let shared_clone = Arc::clone(&shared);

        thread::Builder::new()
            .name("rustcord-tray".into())
            .spawn(move || run_tray_thread(hwnd_clone, shared_clone))
            .ok();

        Self { hwnd_raw, shared }
    }

    pub fn update_state(&self, snapshot: TrayStateSnapshot, balloon: Option<(String, String)>) {
        if let Ok(mut g) = self.shared.lock() {
            g.snapshot = snapshot;
            if balloon.is_some() {
                g.pending_balloon = balloon;
            }
        }
        if let Ok(raw) = self.hwnd_raw.lock()
            && *raw != 0
        {
            let hwnd = HWND(*raw as *mut std::ffi::c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_TRAY_UPDATE, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn shutdown(&self) {
        if let Ok(raw) = self.hwnd_raw.lock()
            && *raw != 0
        {
            let hwnd = HWND(*raw as *mut std::ffi::c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

thread_local! {
    static THREAD_SHARED: std::cell::RefCell<Option<Arc<Mutex<SharedTrayState>>>> = const { std::cell::RefCell::new(None) };
}

fn to_wide_fixed<const N: usize>(s: &str) -> [u16; N] {
    let mut buf = [0u16; N];
    for (i, ch) in s.encode_utf16().take(N - 1).enumerate() {
        buf[i] = ch;
    }
    buf
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn load_app_icon() -> HICON {
    unsafe {
        #[allow(clippy::manual_dangling_ptr)]
        if let Ok(hmod) = GetModuleHandleW(None)
            && let Ok(icon) = LoadIconW(Some(hmod.into()), windows::core::PCWSTR(1 as *const u16))
        {
            return icon;
        }
        LoadIconW(
            None,
            windows::Win32::UI::WindowsAndMessaging::IDI_APPLICATION,
        )
        .unwrap_or_default()
    }
}

fn apply_hotkeys(hwnd: HWND, shared: &Arc<Mutex<SharedTrayState>>) {
    let (want, already) = {
        let g = shared.lock().unwrap();
        (g.snapshot.hotkeys_enabled, g.hotkeys_registered)
    };
    if want && !already {
        unsafe {
            let _ = RegisterHotKey(Some(hwnd), HK_PLAY_PAUSE, MOD_CONTROL | MOD_ALT, 0x20);
            let _ = RegisterHotKey(Some(hwnd), HK_NEXT, MOD_CONTROL | MOD_ALT, 0x27);
            let _ = RegisterHotKey(Some(hwnd), HK_PREV, MOD_CONTROL | MOD_ALT, 0x25);
            let _ = RegisterHotKey(Some(hwnd), HK_TOGGLE_MINI, MOD_CONTROL | MOD_ALT, 0x4D);
        }
        if let Ok(mut g) = shared.lock() {
            g.hotkeys_registered = true;
        }
    } else if !want && already {
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), HK_PLAY_PAUSE);
            let _ = UnregisterHotKey(Some(hwnd), HK_NEXT);
            let _ = UnregisterHotKey(Some(hwnd), HK_PREV);
            let _ = UnregisterHotKey(Some(hwnd), HK_TOGGLE_MINI);
        }
        if let Ok(mut g) = shared.lock() {
            g.hotkeys_registered = false;
        }
    }
}

fn build_nid(hwnd: HWND, tooltip: &str, balloon: Option<&(String, String)>) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY_ICON,
        hIcon: load_app_icon(),
        szTip: to_wide_fixed::<128>(tooltip),
        ..Default::default()
    };
    if let Some((title, body)) = balloon {
        nid.uFlags |= NIF_INFO;
        nid.szInfoTitle = to_wide_fixed::<64>(title);
        nid.szInfo = to_wide_fixed::<256>(body);
        nid.dwInfoFlags = NIIF_INFO;
    }
    nid
}

fn show_context_menu(hwnd: HWND, shared: &Arc<Mutex<SharedTrayState>>) {
    let (snap, cb) = {
        let g = shared.lock().unwrap();
        (g.snapshot.clone(), Arc::clone(&g.on_command))
    };

    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let track_lbl = to_wide_null(if snap.track_label.is_empty() {
            "RustCord · Tidak Memutar"
        } else {
            &snap.track_label
        });
        let _ = AppendMenuW(
            menu,
            MF_STRING | MF_GRAYED,
            0,
            windows::core::PCWSTR(track_lbl.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

        let play_lbl = to_wide_null(if snap.is_playing { "Jeda" } else { "Putar" });
        let next_lbl = to_wide_null("Berikutnya");
        let prev_lbl = to_wide_null("Sebelumnya");
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_PLAY_PAUSE,
            windows::core::PCWSTR(play_lbl.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_NEXT,
            windows::core::PCWSTR(next_lbl.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_PREV,
            windows::core::PCWSTR(prev_lbl.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

        let open_main = to_wide_null("Buka RustCord");
        let open_mini = to_wide_null("Buka Jendela Mini");
        let bg_lbl = to_wide_null("Mode latar belakang");
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_OPEN_MAIN,
            windows::core::PCWSTR(open_main.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_OPEN_MINI,
            windows::core::PCWSTR(open_mini.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if snap.background_mode {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_TOGGLE_BG,
            windows::core::PCWSTR(bg_lbl.as_ptr()),
        );
        let style_lbl = to_wide_null(if snap.is_clean_style {
            "Gaya UI: Clean (klik untuk Glass)"
        } else {
            "Gaya UI: Glass (klik untuk Clean)"
        });
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_TOGGLE_STYLE,
            windows::core::PCWSTR(style_lbl.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let quit_lbl = to_wide_null("Keluar");
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_QUIT,
            windows::core::PCWSTR(quit_lbl.as_ptr()),
        );

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);

        let mapped = match cmd.0 as usize {
            CMD_PLAY_PAUSE => Some(TrayCommand::PlayPause),
            CMD_NEXT => Some(TrayCommand::Next),
            CMD_PREV => Some(TrayCommand::Prev),
            CMD_OPEN_MAIN => Some(TrayCommand::OpenMain),
            CMD_OPEN_MINI => Some(TrayCommand::OpenMini),
            CMD_TOGGLE_BG => Some(TrayCommand::ToggleBackgroundMode),
            CMD_TOGGLE_STYLE => Some(TrayCommand::ToggleUiStyle),
            CMD_QUIT => Some(TrayCommand::Quit),
            _ => None,
        };
        if let Some(c) = mapped {
            cb(c);
        }
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_ICON => {
            let ev = lparam.0 as u32;
            THREAD_SHARED.with(|cell| {
                if let Some(ref shared) = *cell.borrow() {
                    if ev == WM_LBUTTONUP {
                        let cb = Arc::clone(&shared.lock().unwrap().on_command);
                        cb(TrayCommand::ToggleMini);
                    } else if ev == WM_LBUTTONDBLCLK {
                        let cb = Arc::clone(&shared.lock().unwrap().on_command);
                        cb(TrayCommand::OpenMain);
                    } else if ev == WM_RBUTTONUP {
                        show_context_menu(hwnd, shared);
                    }
                }
            });
            LRESULT(0)
        }
        WM_TRAY_UPDATE => {
            THREAD_SHARED.with(|cell| {
                if let Some(ref shared) = *cell.borrow() {
                    apply_hotkeys(hwnd, shared);
                    let (tooltip, balloon) = {
                        let mut g = shared.lock().unwrap();
                        (g.snapshot.tooltip.clone(), g.pending_balloon.take())
                    };
                    let nid = build_nid(hwnd, &tooltip, balloon.as_ref());
                    unsafe {
                        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                    }
                }
            });
            LRESULT(0)
        }
        WM_HOTKEY => {
            THREAD_SHARED.with(|cell| {
                if let Some(ref shared) = *cell.borrow() {
                    let cb = Arc::clone(&shared.lock().unwrap().on_command);
                    match wparam.0 as i32 {
                        HK_PLAY_PAUSE => cb(TrayCommand::PlayPause),
                        HK_NEXT => cb(TrayCommand::Next),
                        HK_PREV => cb(TrayCommand::Prev),
                        HK_TOGGLE_MINI => cb(TrayCommand::ToggleMini),
                        _ => {}
                    }
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            let nid = build_nid(hwnd, "", None);
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                let _ = UnregisterHotKey(Some(hwnd), HK_PLAY_PAUSE);
                let _ = UnregisterHotKey(Some(hwnd), HK_NEXT);
                let _ = UnregisterHotKey(Some(hwnd), HK_PREV);
                let _ = UnregisterHotKey(Some(hwnd), HK_TOGGLE_MINI);
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn run_tray_thread(hwnd_store: Arc<Mutex<isize>>, shared: Arc<Mutex<SharedTrayState>>) {
    THREAD_SHARED.with(|cell| {
        *cell.borrow_mut() = Some(Arc::clone(&shared));
    });

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("RustCordTrayHiddenClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name,
            w!("RustCordTray"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            return;
        };

        if let Ok(mut g) = hwnd_store.lock() {
            *g = hwnd.0 as isize;
        }

        let init_tooltip = shared.lock().unwrap().snapshot.tooltip.clone();
        let nid = build_nid(hwnd, &init_tooltip, None);
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        apply_hotkeys(hwnd, &shared);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            DispatchMessageW(&msg);
        }
    }
}
