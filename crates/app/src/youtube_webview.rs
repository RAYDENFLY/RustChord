use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bitchord_streaming::youtube::player::error::PlayerError;
use bitchord_streaming::youtube::player::potoken::{PoToken, PoTokenCache, PoTokenProvider};
use bitchord_streaming::youtube::{
    GOOGLE_YTM_LOGIN_URL, StoredYoutubeAccount, YTCFG_PROBE_JS, parse_ytcfg_probe_json,
};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginWindowMode {
    SignIn,
    SwitchChannel,
}

/// Launches an on-demand Windows WebView2 window for official Google Sign-In
/// (`accounts.google.com` -> `music.youtube.com`) or channel switching.
/// Never reads passwords, never steals Chrome cookies, and tears down WebView2 on exit.
pub async fn open_google_login_window(
    mode: LoginWindowMode,
) -> Result<StoredYoutubeAccount, String> {
    #[cfg(target_os = "windows")]
    {
        let (tx, rx) = oneshot::channel();
        std::thread::Builder::new()
            .name("bitchord-ytm-login-wv2".to_string())
            .spawn(move || {
                let res = win_impl::run_login_window(mode);
                let _ = tx.send(res);
            })
            .map_err(|e| format!("Failed to spawn WebView2 login thread: {e}"))?;

        rx.await
            .map_err(|_| "WebView2 login window closed unexpectedly".to_string())?
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = mode;
        Err("On-demand WebView2 login is only supported on Windows".to_string())
    }
}

/// On-demand WebView2 BotGuard PoToken minter.
/// Spawns a temporary hidden WebView2 only when a PoToken is needed and not cached,
/// then immediately closes the WebView2 instance after minting.
pub struct WebView2PoTokenProvider {
    cache: Arc<PoTokenCache>,
}

impl Default for WebView2PoTokenProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl WebView2PoTokenProvider {
    pub fn new() -> Self {
        Self {
            cache: Arc::new(PoTokenCache::default()),
        }
    }

    async fn mint_with_binding(&self, binding: &str) -> Result<PoToken, PlayerError> {
        if let Some(cached) = self.cache.get(binding) {
            return Ok(cached);
        }

        #[cfg(target_os = "windows")]
        {
            const BG_API_KEY: &str = "AIzaSyDyT5W0Jh49F30Pqqtyfdf7pDLFKLJoAnw";
            const BG_REQUEST_KEY: &str = "O43z0dpjhgX20SCx4KAo";

            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|e| PlayerError::PoTokenRequired(e.to_string()))?;

            // 1. Fetch BotGuard Create challenge
            let create_resp: serde_json::Value = client
                .post("https://www.youtube.com/api/jnn/v1/Create")
                .header("X-Goog-Api-Key", BG_API_KEY)
                .header("Content-Type", "application/json+protobuf")
                .body(format!("[\"{BG_REQUEST_KEY}\"]"))
                .send()
                .await
                .map_err(|e| {
                    PlayerError::PoTokenRequired(format!("BotGuard Create HTTP error: {e}"))
                })?
                .json()
                .await
                .map_err(|e| {
                    PlayerError::PoTokenRequired(format!("BotGuard Create JSON error: {e}"))
                })?;

            let arr = create_resp.as_array().ok_or_else(|| {
                PlayerError::PoTokenRequired("Unexpected BotGuard Create response".into())
            })?;
            let program = arr
                .get(1)
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let global_name = arr
                .get(1)
                .and_then(|v| v.as_array())
                .and_then(|a| a.get(2))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let bg_script = arr
                .get(1)
                .and_then(|v| v.as_array())
                .and_then(|a| a.get(4))
                .and_then(|v| v.as_str())
                .or_else(|| {
                    arr.get(1)
                        .and_then(|v| v.as_array())
                        .and_then(|a| a.get(5))
                        .and_then(|v| v.as_str())
                })
                .unwrap_or_default()
                .to_string();

            if program.is_empty() || global_name.is_empty() || bg_script.is_empty() {
                return Err(PlayerError::PoTokenRequired(
                    "BotGuard Create did not return expected VM payload".into(),
                ));
            }

            // 2. Run BotGuard inside temporary hidden WebView2
            let binding_owned = binding.to_string();
            let (tx, rx) = oneshot::channel();
            std::thread::Builder::new()
                .name("bitchord-botguard-wv2".to_string())
                .spawn(move || {
                    let res = win_impl::mint_potoken_blocking(
                        &global_name,
                        &program,
                        &bg_script,
                        &binding_owned,
                    );
                    let _ = tx.send(res);
                })
                .map_err(|e| {
                    PlayerError::PoTokenRequired(format!(
                        "Failed to spawn BotGuard WebView2 thread: {e}"
                    ))
                })?;

            let bg_resp = rx
                .await
                .map_err(|_| {
                    PlayerError::PoTokenRequired("BotGuard WebView2 channel closed".into())
                })?
                .map_err(PlayerError::PoTokenRequired)?;

            // 3. Exchange BotGuard response for integrityToken
            let it_resp: serde_json::Value = client
                .post("https://www.youtube.com/api/jnn/v1/GenerateIT")
                .header("X-Goog-Api-Key", BG_API_KEY)
                .header("Content-Type", "application/json+protobuf")
                .body(format!("[\"{BG_REQUEST_KEY}\",\"{bg_resp}\"]"))
                .send()
                .await
                .map_err(|e| {
                    PlayerError::PoTokenRequired(format!("BotGuard GenerateIT HTTP error: {e}"))
                })?
                .json()
                .await
                .map_err(|e| {
                    PlayerError::PoTokenRequired(format!("BotGuard GenerateIT JSON error: {e}"))
                })?;

            let token_str = it_resp
                .as_array()
                .and_then(|a| a.first())
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    PlayerError::PoTokenRequired(
                        "GenerateIT response missing integrityToken".into(),
                    )
                })?
                .to_string();

            let token = PoToken {
                value: token_str,
                minted_at: std::time::Instant::now(),
                ttl: Duration::from_secs(6 * 3600),
            };
            self.cache.insert(binding.to_string(), token.clone());
            Ok(token)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = binding;
            Err(PlayerError::PoTokenRequired(
                "WebView2 BotGuard helper is only supported on Windows".into(),
            ))
        }
    }
}

#[async_trait]
impl PoTokenProvider for WebView2PoTokenProvider {
    async fn mint_player_token(&self, visitor_data: &str) -> Result<PoToken, PlayerError> {
        self.mint_with_binding(visitor_data).await
    }

    async fn mint_stream_token(&self, video_id: &str) -> Result<PoToken, PlayerError> {
        self.mint_with_binding(video_id).await
    }
}

#[cfg(target_os = "windows")]
mod win_impl {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    use serde_json::Value;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW, CreateCoreWebView2EnvironmentWithOptions,
        ICoreWebView2, ICoreWebView2_2, ICoreWebView2Controller, ICoreWebView2Environment,
        ICoreWebView2Environment3,
    };
    use webview2_com::{
        CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
        GetCookiesCompletedHandler,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        BS_PUSHBUTTON, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow,
        DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW, IDC_ARROW,
        LoadCursorW, MB_ICONINFORMATION, MB_OK, MSG, PostQuitMessage, RegisterClassW, SW_HIDE,
        SW_SHOW, SetWindowLongPtrW, ShowWindow, TranslateMessage, WM_CLOSE, WM_COMMAND, WM_DESTROY,
        WM_SIZE, WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    use super::{
        GOOGLE_YTM_LOGIN_URL, LoginWindowMode, StoredYoutubeAccount, YTCFG_PROBE_JS,
        parse_ytcfg_probe_json,
    };

    const ID_CONFIRM_BTN: usize = 1001;
    const ID_CANCEL_BTN: usize = 1002;
    const TOOLBAR_HEIGHT: i32 = 44;

    struct LoginWindowState {
        hwnd: HWND,
        confirm_btn: HWND,
        cancel_btn: HWND,
        controller: Option<ICoreWebView2Controller>,
        webview: Option<ICoreWebView2>,
        result: Option<Result<StoredYoutubeAccount, String>>,
        mode: LoginWindowMode,
    }

    fn user_data_dir(subdir: &str) -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let mapped = match subdir {
            "WebView2Auth" => "auth",
            "WebView2BotGuard" => "botguard",
            other => other,
        };
        let target = base.join("RustCord").join("webview2").join(mapped);
        if !target.exists() {
            let legacy = base.join("BitChord").join(subdir);
            if legacy.is_dir() {
                fn copy_dir_safe(src: &std::path::Path, dst: &std::path::Path) {
                    if std::fs::create_dir_all(dst).is_err() {
                        return;
                    }
                    if let Ok(entries) = std::fs::read_dir(src) {
                        for entry in entries.flatten() {
                            let ty = match entry.file_type() {
                                Ok(t) => t,
                                Err(_) => continue,
                            };
                            let dst_p = dst.join(entry.file_name());
                            if ty.is_dir() {
                                copy_dir_safe(&entry.path(), &dst_p);
                            } else if !dst_p.exists() {
                                let _ = std::fs::copy(entry.path(), &dst_p);
                            }
                        }
                    }
                }
                copy_dir_safe(&legacy, &target);
            }
        }
        target
    }

    pub fn run_login_window(mode: LoginWindowMode) -> Result<StoredYoutubeAccount, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }

        let class_name = HSTRING::from("BitChordWebView2LoginWnd");
        let hinstance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(login_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }

        let title = match mode {
            LoginWindowMode::SignIn => "RustCord — Google Sign-In (Select Channel, then Confirm)",
            LoginWindowMode::SwitchChannel => {
                "RustCord — Switch YouTube Music Channel, then Confirm"
            }
        };
        let title_h = HSTRING::from(title);
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                &class_name,
                &title_h,
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                980,
                740,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

        let confirm_text = HSTRING::from("Confirm & Save Session");
        let cancel_text = HSTRING::from("Cancel");
        let btn_class = HSTRING::from("BUTTON");

        let confirm_btn = unsafe {
            CreateWindowExW(
                Default::default(),
                &btn_class,
                &confirm_text,
                WS_CHILD
                    | WS_VISIBLE
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                12,
                8,
                190,
                28,
                Some(hwnd),
                Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                    ID_CONFIRM_BTN as *mut _,
                )),
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| format!("Create confirm button failed: {e}"))?;

        let cancel_btn = unsafe {
            CreateWindowExW(
                Default::default(),
                &btn_class,
                &cancel_text,
                WS_CHILD
                    | WS_VISIBLE
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                212,
                8,
                96,
                28,
                Some(hwnd),
                Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                    ID_CANCEL_BTN as *mut _,
                )),
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| format!("Create cancel button failed: {e}"))?;

        let state = Rc::new(RefCell::new(LoginWindowState {
            hwnd,
            confirm_btn,
            cancel_btn,
            controller: None,
            webview: None,
            result: None,
            mode,
        }));
        let state_ptr = Rc::into_raw(Rc::clone(&state));
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        // Initialize WebView2 environment in isolated user data folder
        let data_dir = user_data_dir("WebView2Auth");
        let _ = std::fs::create_dir_all(&data_dir);
        let data_dir_h = HSTRING::from(data_dir.to_string_lossy().as_ref());
        let state_for_env = Rc::clone(&state);

        let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |err, env: Option<ICoreWebView2Environment>| {
                if let Err(e) = err {
                    state_for_env.borrow_mut().result =
                        Some(Err(format!("WebView2 environment error: {e}")));
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return Ok(());
                }
                let Some(env) = env else {
                    return Ok(());
                };
                let state_for_ctrl = Rc::clone(&state_for_env);
                let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |err, ctrl: Option<ICoreWebView2Controller>| {
                        if let Err(e) = err {
                            state_for_ctrl.borrow_mut().result =
                                Some(Err(format!("WebView2 controller error: {e}")));
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                            return Ok(());
                        }
                        let Some(ctrl) = ctrl else {
                            return Ok(());
                        };
                        let mut rect = RECT::default();
                        unsafe {
                            let _ = GetClientRect(hwnd, &mut rect);
                            rect.top = TOOLBAR_HEIGHT;
                            let _ = ctrl.SetBounds(rect);
                            let _ = ctrl.SetIsVisible(true);
                        }
                        if let Ok(wv) = unsafe { ctrl.CoreWebView2() } {
                            let mode_now = state_for_ctrl.borrow().mode;
                            if mode_now == LoginWindowMode::SignIn
                                && let Ok(wv2) =
                                    windows::core::Interface::cast::<ICoreWebView2_2>(&wv)
                                && let Ok(cm) = unsafe { wv2.CookieManager() }
                            {
                                let _ = unsafe { cm.DeleteAllCookies() };
                            }
                            let target_url = match mode_now {
                                LoginWindowMode::SignIn => GOOGLE_YTM_LOGIN_URL,
                                LoginWindowMode::SwitchChannel => "https://music.youtube.com/",
                            };
                            let url_h = HSTRING::from(target_url);
                            let _ = unsafe { wv.Navigate(&url_h) };
                            state_for_ctrl.borrow_mut().webview = Some(wv);
                        }
                        state_for_ctrl.borrow_mut().controller = Some(ctrl);
                        Ok(())
                    },
                ));
                unsafe {
                    let _ = env.CreateCoreWebView2Controller(hwnd, &ctrl_handler);
                }
                Ok(())
            },
        ));

        let hr = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(data_dir_h.as_ptr()),
                None,
                &env_handler,
            )
        };
        if let Err(e) = hr {
            unsafe {
                let _ = DestroyWindow(hwnd);
                drop(Rc::from_raw(state_ptr));
                CoUninitialize();
            }
            return Err(format!(
                "CreateCoreWebView2EnvironmentWithOptions failed: {e}"
            ));
        }

        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).into() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let result = state
            .borrow_mut()
            .result
            .take()
            .unwrap_or_else(|| Err("Google Sign-In cancelled by user".to_string()));

        unsafe {
            drop(Rc::from_raw(state_ptr));
            CoUninitialize();
        }
        result
    }

    fn trigger_capture(state: &Rc<RefCell<LoginWindowState>>) {
        let (hwnd, wv) = {
            let st = state.borrow();
            (st.hwnd, st.webview.clone())
        };
        let Some(wv) = wv else {
            return;
        };
        let Ok(wv2) = windows::core::Interface::cast::<ICoreWebView2_2>(&wv) else {
            return;
        };
        let Ok(cm) = (unsafe { wv2.CookieManager() }) else {
            return;
        };

        let music_origin = HSTRING::from("https://music.youtube.com");
        let state_c = Rc::clone(state);
        let wv_c = wv.clone();

        let cookie_handler = GetCookiesCompletedHandler::create(Box::new(move |err, list| {
            if err.is_err() {
                show_info(
                    hwnd,
                    "Could not read YouTube Music cookies yet. Please finish signing in first.",
                );
                return Ok(());
            }
            let mut pairs = Vec::new();
            if let Some(list) = list {
                let mut count: u32 = 0;
                let _ = unsafe { list.Count(&mut count) };
                for idx in 0..count {
                    if let Ok(cookie) = unsafe { list.GetValueAtIndex(idx) } {
                        let mut name_pw = PWSTR::null();
                        let mut val_pw = PWSTR::null();
                        unsafe {
                            let _ = cookie.Name(&mut name_pw);
                            let _ = cookie.Value(&mut val_pw);
                        }
                        let name = unsafe { name_pw.to_string().unwrap_or_default() };
                        let val = unsafe { val_pw.to_string().unwrap_or_default() };
                        if !name.is_empty() && !val.is_empty() {
                            pairs.push(format!("{name}={val}"));
                        }
                    }
                }
            }
            let cookie_header = pairs.join("; ");
            let script_h = HSTRING::from(YTCFG_PROBE_JS);
            let state_s = Rc::clone(&state_c);

            let exec_handler = ExecuteScriptCompletedHandler::create(Box::new(
                move |err, json_res: String| {
                    if err.is_err() {
                        show_info(
                            hwnd,
                            "YouTube Music page is not ready yet. Navigate to music.youtube.com and try again.",
                        );
                        return Ok(());
                    }
                    match parse_ytcfg_probe_json(&json_res, &cookie_header) {
                        Ok(account) => {
                            state_s.borrow_mut().result = Some(Ok(account));
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                        }
                        Err(reason) => {
                            show_info(
                                hwnd,
                                &format!(
                                    "Not ready to save session yet:\n{reason}\n\nFinish signing in and select your Personal or Brand channel on music.youtube.com, then click Confirm."
                                ),
                            );
                        }
                    }
                    Ok(())
                },
            ));

            unsafe {
                let _ = wv_c.ExecuteScript(&script_h, &exec_handler);
            }
            Ok(())
        }));

        unsafe {
            let _ = cm.GetCookies(&music_origin, &cookie_handler);
        }
    }

    fn show_info(hwnd: HWND, text: &str) {
        let title = HSTRING::from("RustCord Google Sign-In");
        let body = HSTRING::from(text);
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                Some(hwnd),
                &body,
                &title,
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }

    unsafe extern "system" fn login_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr =
            unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<LoginWindowState>;
        match msg {
            WM_SIZE => {
                if !ptr.is_null() {
                    let st = unsafe { &*ptr }.borrow();
                    let _ = st.confirm_btn;
                    let _ = st.cancel_btn;
                    if let Some(ref ctrl) = st.controller {
                        let mut rect = RECT::default();
                        unsafe {
                            let _ = GetClientRect(hwnd, &mut rect);
                            rect.top = TOOLBAR_HEIGHT;
                            let _ = ctrl.SetBounds(rect);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let cmd_id = wparam.0 & 0xffff;
                if !ptr.is_null() {
                    let state = unsafe { Rc::from_raw(ptr) };
                    let state_clone = Rc::clone(&state);
                    std::mem::forget(state);
                    if cmd_id == ID_CONFIRM_BTN {
                        trigger_capture(&state_clone);
                    } else if cmd_id == ID_CANCEL_BTN {
                        state_clone.borrow_mut().result =
                            Some(Err("Google Sign-In cancelled by user".to_string()));
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                if !ptr.is_null() {
                    let st = unsafe { &*ptr };
                    if let Some(ctrl) = st.borrow_mut().controller.take() {
                        unsafe {
                            let _ = ctrl.Close();
                        }
                    }
                }
                unsafe {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    unsafe extern "system" fn hidden_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// Blocking BotGuard snapshot runner via temporary hidden WebView2 on an STA thread.
    pub fn mint_potoken_blocking(
        global_name: &str,
        program: &str,
        bg_script: &str,
        binding: &str,
    ) -> Result<String, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let result = run_hidden_botguard_wv2(global_name, program, bg_script, binding);
        unsafe {
            CoUninitialize();
        }
        result
    }

    fn run_hidden_botguard_wv2(
        global_name: &str,
        program: &str,
        bg_script: &str,
        binding: &str,
    ) -> Result<String, String> {
        let class_name = HSTRING::from("BitChordHiddenBotGuardWnd");
        let hinstance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(hidden_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                &class_name,
                PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                64,
                64,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| e.to_string())?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }

        let html = format!(
            "<!DOCTYPE html><html><head><script>{bg_script}</script></head><body>\
            <script>\
            window.__bcBgRun = async function(globalName, program, binding) {{\
              var vm = window[globalName];\
              if (!vm || !vm.a) throw new Error('BotGuard VM missing');\
              var fns = null;\
              vm.a(program, function(a,b,c,d){{ fns = {{ asyncSnapshotFunction: a }}; }}, true, undefined, function(){{}}, [[],[]]);\
              for (var i = 0; i < 200 && (!fns || !fns.asyncSnapshotFunction); i++) {{ await new Promise(r => setTimeout(r, 10)); }}\
              if (!fns || !fns.asyncSnapshotFunction) throw new Error('BotGuard snapshot timeout');\
              var sigOut = [];\
              var bgResp = await new Promise(function(resolve) {{\
                fns.asyncSnapshotFunction(resolve, [undefined, undefined, sigOut, undefined]);\
              }});\
              return {{ botguardResponse: bgResp, webPoSignalOutput: sigOut }};\
            }};\
            </script></body></html>"
        );

        let data_dir = user_data_dir("WebView2BotGuard");
        let _ = std::fs::create_dir_all(&data_dir);
        let data_dir_h = HSTRING::from(data_dir.to_string_lossy().as_ref());

        let outcome: Rc<RefCell<Option<Result<String, String>>>> = Rc::new(RefCell::new(None));
        let outcome_c = Rc::clone(&outcome);
        let g_name = global_name.to_string();
        let prog = program.to_string();
        let bind = binding.to_string();

        let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |err, env: Option<ICoreWebView2Environment>| {
                if let Err(e) = err {
                    *outcome_c.borrow_mut() = Some(Err(format!("WebView2 env error: {e}")));
                    unsafe {
                        PostQuitMessage(0);
                    }
                    return Ok(());
                }
                let Some(env) = env else {
                    return Ok(());
                };
                let outcome_c2 = Rc::clone(&outcome_c);
                let g2 = g_name.clone();
                let p2 = prog.clone();
                let b2 = bind.clone();
                let html_c = html.clone();

                let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |err, ctrl: Option<ICoreWebView2Controller>| {
                        if let Err(e) = err {
                            *outcome_c2.borrow_mut() =
                                Some(Err(format!("WebView2 ctrl error: {e}")));
                            unsafe {
                                PostQuitMessage(0);
                            }
                            return Ok(());
                        }
                        let Some(ctrl) = ctrl else {
                            return Ok(());
                        };
                        let Ok(wv) = (unsafe { ctrl.CoreWebView2() }) else {
                            unsafe {
                                PostQuitMessage(0);
                            }
                            return Ok(());
                        };
                        if let Ok(env3) =
                            windows::core::Interface::cast::<ICoreWebView2Environment3>(&wv)
                        {
                            let _ = env3;
                        }
                        let _ = COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW;
                        let html_h = HSTRING::from(&html_c);
                        let _ = unsafe { wv.NavigateToString(&html_h) };

                        let call_js = format!(
                            "window.__bcBgRun({}, {}, {})",
                            serde_json::to_string(&g2).unwrap_or_default(),
                            serde_json::to_string(&p2).unwrap_or_default(),
                            serde_json::to_string(&b2).unwrap_or_default(),
                        );
                        let call_h = HSTRING::from(&call_js);
                        let outcome_c3 = Rc::clone(&outcome_c2);
                        let ctrl_close = ctrl.clone();

                        let exec_handler = ExecuteScriptCompletedHandler::create(Box::new(
                            move |err, res_json: String| {
                                let final_res = if let Err(e) = err {
                                    Err(format!("BotGuard JS exec error: {e}"))
                                } else {
                                    extract_bg_response(&res_json)
                                };
                                *outcome_c3.borrow_mut() = Some(final_res);
                                unsafe {
                                    let _ = ctrl_close.Close();
                                    PostQuitMessage(0);
                                }
                                Ok(())
                            },
                        ));
                        unsafe {
                            let _ = wv.ExecuteScript(&call_h, &exec_handler);
                        }
                        Ok(())
                    },
                ));
                unsafe {
                    let _ = env.CreateCoreWebView2Controller(hwnd, &ctrl_handler);
                }
                Ok(())
            },
        ));

        let _ = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(data_dir_h.as_ptr()),
                None,
                &env_handler,
            )
        };

        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).into() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = DestroyWindow(hwnd);
        }

        outcome
            .borrow_mut()
            .take()
            .unwrap_or_else(|| Err("BotGuard WebView2 exited without result".to_string()))
    }

    fn extract_bg_response(res_json: &str) -> Result<String, String> {
        let val: Value = serde_json::from_str(res_json).map_err(|e| e.to_string())?;
        val.get("botguardResponse")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| "BotGuard JS did not return botguardResponse".to_string())
    }
}
