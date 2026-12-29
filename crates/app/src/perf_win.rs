#![cfg(windows)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_DWORD,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetProcessInformation, SetThreadInformation, SetThreadPriority,
    THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
    THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_BELOW_NORMAL,
    THREAD_PRIORITY_NORMAL, ThreadPowerThrottling,
};
use windows::core::{PCWSTR, w};

static ECO_QOS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Set current thread priority for non-audio background workers.
pub fn set_current_thread_low_priority(low: bool) {
    unsafe {
        let prio = if low {
            THREAD_PRIORITY_BELOW_NORMAL
        } else {
            THREAD_PRIORITY_NORMAL
        };
        let _ = SetThreadPriority(GetCurrentThread(), prio);
    }
}

/// Exempt the current audio/decoder thread from Windows EcoQoS throttling and elevate priority
/// so playback remains glitch-free even when the window is minimized or power-saver mode is active.
pub fn exempt_audio_thread_from_eco_qos() {
    let state = THREAD_POWER_THROTTLING_STATE {
        Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    unsafe {
        let _ = SetThreadInformation(
            GetCurrentThread(),
            ThreadPowerThrottling,
            (&state as *const THREAD_POWER_THROTTLING_STATE).cast::<c_void>(),
            std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
        );
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Enable or disable Windows EcoQoS (`PROCESS_POWER_THROTTLING_EXECUTION_SPEED`) on the process.
/// Only applies state change when transitioning to avoid redundant syscalls.
pub fn set_process_eco_qos(enable: bool) {
    let prev = ECO_QOS_ACTIVE.swap(enable, Ordering::Relaxed);
    if prev == enable {
        return;
    }
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enable {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };
    unsafe {
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast::<c_void>(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
    tracing::debug!(target: "rustcord::perf", eco_qos = enable, "Updated process EcoQoS");
}

/// Register per-application DirectX GPU preference (`GpuPreference=1;` = Power Saving / Integrated GPU)
/// in `HKCU\Software\Microsoft\DirectX\UserGpuPreferences` so RustCord does not contend with games
/// on the discrete GPU.
pub fn apply_integrated_gpu_preference(enable: bool) {
    let Ok(exe_path) = std::env::current_exe() else {
        return;
    };
    let exe_str = exe_path.to_string_lossy();
    let mut exe_wide: Vec<u16> = exe_str.encode_utf16().collect();
    exe_wide.push(0);

    unsafe {
        let mut hkey = windows::Win32::System::Registry::HKEY::default();
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\DirectX\\UserGpuPreferences"),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if status.is_err() {
            return;
        }
        if enable {
            let val_wide: Vec<u16> = "GpuPreference=1;\0".encode_utf16().collect();
            let bytes =
                std::slice::from_raw_parts(val_wide.as_ptr().cast::<u8>(), val_wide.len() * 2);
            let _ = RegSetValueExW(
                hkey,
                PCWSTR(exe_wide.as_ptr()),
                Some(0),
                REG_SZ,
                Some(bytes),
            );
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(exe_wide.as_ptr()));
        }
        let _ = RegCloseKey(hkey);
    }
    tracing::debug!(
        target: "rustcord::perf",
        integrated_gpu = enable,
        exe = %exe_str,
        "Updated Windows UserGpuPreferences"
    );
}

/// Returns `true` when Windows AppsUseLightTheme == 0 (dark mode) or key is absent.
pub fn is_windows_system_dark() -> bool {
    let mut val: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut val as *mut u32).cast::<c_void>()),
            Some(&mut size),
        )
    };
    if status.is_ok() && KEY_READ.0 != 0 {
        return val == 0;
    }
    true
}
