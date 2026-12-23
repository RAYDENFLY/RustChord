#![cfg(windows)]

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
};

pub const GAME_ENTER_DEBOUNCE: Duration = Duration::from_secs(5);
pub const GAME_EXIT_DEBOUNCE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Default)]
pub struct GameDebounceTracker {
    pub active: bool,
    condition_since: Option<Instant>,
    clear_since: Option<Instant>,
}

impl GameDebounceTracker {
    /// Returns `Some(true)` on transition into Game Mode, `Some(false)` on transition out.
    pub fn update(&mut self, detected: bool, now: Instant) -> Option<bool> {
        if detected {
            self.clear_since = None;
            if self.active {
                return None;
            }
            let start = *self.condition_since.get_or_insert(now);
            if now.saturating_duration_since(start) >= GAME_ENTER_DEBOUNCE {
                self.active = true;
                self.condition_since = None;
                return Some(true);
            }
        } else {
            self.condition_since = None;
            if !self.active {
                return None;
            }
            let start = *self.clear_since.get_or_insert(now);
            if now.saturating_duration_since(start) >= GAME_EXIT_DEBOUNCE {
                self.active = false;
                self.clear_since = None;
                return Some(false);
            }
        }
        None
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.condition_since = None;
        self.clear_since = None;
    }
}

#[derive(Debug, Clone, Default)]
pub struct GameDetectionResult {
    pub detected: bool,
    pub reason: String,
    pub process_name: Option<String>,
}

fn foreground_process_exe(hwnd: HWND) -> Option<String> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    unsafe {
        let Ok(hproc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            hproc,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(hproc);
        if !ok || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
    }
}

fn is_window_covering_monitor(hwnd: HWND) -> bool {
    if hwnd.0.is_null() || unsafe { !IsWindowVisible(hwnd).as_bool() } {
        return false;
    }
    let mut win_rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut win_rect) }.is_err() {
        return false;
    }
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if hmon.0.is_null() {
        return false;
    }
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { !GetMonitorInfoW(hmon, &mut mi).as_bool() } {
        return false;
    }
    let mon = mi.rcMonitor;
    let mon_w = mon.right - mon.left;
    let mon_h = mon.bottom - mon.top;
    if mon_w <= 0 || mon_h <= 0 {
        return false;
    }
    win_rect.left <= mon.left + 2
        && win_rect.top <= mon.top + 2
        && win_rect.right >= mon.right - 2
        && win_rect.bottom >= mon.bottom - 2
}

pub fn list_running_user_processes() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return out;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
        loop {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if !name.is_empty()
                && !name.eq_ignore_ascii_case("svchost.exe")
                && !name.eq_ignore_ascii_case("conhost.exe")
                && !name.eq_ignore_ascii_case("rustcord.exe")
                && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(&name))
            {
                out.push(name);
            }
            if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(snap);
    }
    out.sort_by_key(|s| s.to_ascii_lowercase());
    out
}

fn is_excluded_exe(exe: &str, exclusions: &[String]) -> bool {
    exe.eq_ignore_ascii_case("rustcord.exe")
        || exclusions.iter().any(|e| e.eq_ignore_ascii_case(exe))
}

/// Evaluates whether a game is currently running using only standard Windows shell/window APIs.
pub fn detect_game_now(game_processes: &[String], exclusions: &[String]) -> GameDetectionResult {
    let fg_hwnd = unsafe { GetForegroundWindow() };
    let fg_exe = foreground_process_exe(fg_hwnd);

    // If foreground is explicitly excluded (browser, video player, explorer, PowerPoint),
    // do not trigger fullscreen/QUNS heuristics for it.
    let fg_excluded = fg_exe
        .as_deref()
        .is_some_and(|e| is_excluded_exe(e, exclusions));

    // 1. Check explicit game process list
    if !game_processes.is_empty() {
        let running = list_running_user_processes();
        for proc_name in running {
            if game_processes
                .iter()
                .any(|g| g.eq_ignore_ascii_case(&proc_name))
            {
                return GameDetectionResult {
                    detected: true,
                    reason: format!("Proses game: {proc_name}"),
                    process_name: Some(proc_name),
                };
            }
        }
    }

    if !fg_excluded {
        // 2. SHQueryUserNotificationState (QUNS_BUSY / QUNS_RUNNING_D3D_FULL_SCREEN / QUNS_PRESENTATION_MODE)
        if let Ok(state) = unsafe { SHQueryUserNotificationState() }
            && (state == QUNS_RUNNING_D3D_FULL_SCREEN
                || state == QUNS_BUSY
                || state == QUNS_PRESENTATION_MODE)
        {
            return GameDetectionResult {
                detected: true,
                reason: format!("SHQueryUserNotificationState ({state:?})"),
                process_name: fg_exe,
            };
        }

        // 3. Fullscreen/borderless foreground window covering entire monitor
        if let Some(ref exe) = fg_exe
            && is_window_covering_monitor(fg_hwnd)
        {
            return GameDetectionResult {
                detected: true,
                reason: format!("Fullscreen foreground: {exe}"),
                process_name: Some(exe.clone()),
            };
        }
    }

    GameDetectionResult::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_debounce_requires_5s_enter_and_10s_exit() {
        let mut tracker = GameDebounceTracker::default();
        let t0 = Instant::now();

        assert_eq!(tracker.update(true, t0), None);
        assert_eq!(tracker.update(true, t0 + Duration::from_secs(4)), None);
        assert!(!tracker.active);

        // Crosses 5s threshold
        assert_eq!(
            tracker.update(true, t0 + Duration::from_secs(5)),
            Some(true)
        );
        assert!(tracker.active);

        // Brief 3s drop does not exit Game Mode
        assert_eq!(tracker.update(false, t0 + Duration::from_secs(6)), None);
        assert_eq!(tracker.update(false, t0 + Duration::from_secs(15)), None);
        assert!(tracker.active);

        // Crosses 10s clear threshold
        assert_eq!(
            tracker.update(false, t0 + Duration::from_secs(16)),
            Some(false)
        );
        assert!(!tracker.active);
    }

    #[test]
    fn exclusion_list_blocks_browsers_and_players() {
        let ex = vec!["chrome.exe".to_string(), "vlc.exe".to_string()];
        assert!(is_excluded_exe("Chrome.exe", &ex));
        assert!(is_excluded_exe("vlc.exe", &ex));
        assert!(is_excluded_exe("rustcord.exe", &ex));
        assert!(!is_excluded_exe("valorant.exe", &ex));
    }
}
