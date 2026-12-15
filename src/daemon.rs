use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

use crate::config::Config;
use crate::engine::Engine;
use crate::imaging;

/// Spawn a background `notify` watcher on `cfg.personal_dir` with 3-second debounce
/// that incrementally rebuilds 16:9 wallpapers into `cfg.cache_dir`.
fn spawn_folder_watcher(cfg: Config) {
    if cfg.personal_dir.trim().is_empty() || cfg.cache_dir.trim().is_empty() {
        return;
    }
    let watch_dir = cfg.personal_dir.clone();
    if !Path::new(&watch_dir).is_dir() {
        return;
    }

    thread::spawn(move || {
        let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
        let Ok(mut watcher) = RecommendedWatcher::new(
            move |res| {
                let _ = tx.send(res);
            },
            notify::Config::default(),
        ) else {
            return;
        };
        if watcher
            .watch(Path::new(&watch_dir), RecursiveMode::NonRecursive)
            .is_err()
        {
            return;
        }

        while rx.recv().is_ok() {
            // Debounce burst of writes/copies (3s quiet window).
            while rx.recv_timeout(Duration::from_secs(3)).is_ok() {}
            let _ = imaging::sync_16x9(&cfg, false);
        }
    });
}

#[cfg(windows)]
pub fn run(engine: Engine) -> Result<(), String> {
    win_daemon::run(engine)
}

#[cfg(not(windows))]
pub fn run(mut engine: Engine) -> Result<(), String> {
    let _ = engine.force_work();
    let _ = engine.apply_for_network();
    spawn_folder_watcher(engine.cfg.clone());

    let rotate_every = Duration::from_secs(engine.cfg.rotate_minutes.max(1) * 60);
    let mut elapsed = Duration::ZERO;
    let poll = Duration::from_secs(5);

    loop {
        thread::sleep(poll);
        elapsed += poll;
        let personal_active = engine.apply_for_network().unwrap_or(false);
        if personal_active && elapsed >= rotate_every {
            let _ = engine.reroll_personal(true);
            elapsed = Duration::ZERO;
        } else if !personal_active {
            elapsed = Duration::ZERO;
        }
    }
}

#[cfg(windows)]
mod win_daemon {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::ptr;
    use std::thread;

    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::NetworkManagement::IpHelper::{
        CancelMibChangeNotify2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, NotifyIpInterfaceChange,
    };
    use windows::Win32::Networking::WinSock::AF_INET;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
    };
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_F9, VK_F10,
    };
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
        DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HICON, KillTimer,
        MF_SEPARATOR, MF_STRING, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND, PostMessageW,
        PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
        TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_COMMAND, WM_ENDSESSION, WM_HOTKEY, WM_LBUTTONUP, WM_NULL,
        WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_RBUTTONUP, WM_TIMER, WM_USER,
        WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
    };
    use windows::core::{PCWSTR, w};

    use super::spawn_folder_watcher;
    use crate::engine::Engine;
    use crate::imaging;

    const WM_NET_CHANGE: u32 = WM_USER + 1;
    const WM_TRAY_ICON: u32 = WM_USER + 2;
    const TRAY_ICON_ID: u32 = 1;
    const HOTKEY_TOGGLE: i32 = 1;
    const HOTKEY_REROLL: i32 = 2;
    const TIMER_ROTATE: usize = 1;
    const TIMER_NET_DEBOUNCE: usize = 2;
    const CMD_TOGGLE: usize = 1001;
    const CMD_REROLL: usize = 1002;
    const CMD_SYNC: usize = 1003;
    const CMD_QUIT: usize = 1004;

    struct DaemonState {
        engine: Engine,
        rotate_ms: u32,
        tray_icon: Option<HICON>,
        taskbar_created_msg: u32,
    }

    thread_local! {
        static STATE: RefCell<Option<DaemonState>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn ip_change_cb(
        caller_context: *const c_void,
        _row: *const MIB_IPINTERFACE_ROW,
        _notif_type: MIB_NOTIFICATION_TYPE,
    ) {
        if !caller_context.is_null() {
            let hwnd = HWND(caller_context as *mut c_void);
            // SAFETY: `caller_context` is the daemon `HWND` and `CancelMibChangeNotify2` runs before `DestroyWindow`.
            unsafe {
                let _ = PostMessageW(hwnd, WM_NET_CHANGE, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn create_tray_hicon() -> Option<HICON> {
        const W: usize = 16;
        const H: usize = 16;
        let mut xor_bits = [0u8; W * H * 4];
        for y in 0..H {
            for x in 0..W {
                let idx = (y * W + x) * 4;
                let border = x == 0 || y == 0 || x == W - 1 || y == H - 1;
                let right_half = x >= W / 2;
                let (r, g, b) = if border {
                    (51u8, 65u8, 85u8)
                } else if right_half {
                    (173u8, 23u8, 23u8)
                } else {
                    (30u8, 41u8, 59u8)
                };
                xor_bits[idx] = b;
                xor_bits[idx + 1] = g;
                xor_bits[idx + 2] = r;
                xor_bits[idx + 3] = 255;
            }
        }
        let and_mask = [0u8; (W / 8) * H];
        // SAFETY: `and_mask` (1bpp) and `xor_bits` (32bpp) match the 16x16 icon dimensions.
        unsafe {
            CreateIcon(
                None,
                W as i32,
                H as i32,
                1,
                32,
                and_mask.as_ptr(),
                xor_bits.as_ptr(),
            )
            .ok()
        }
    }

    fn build_notify_data(hwnd: HWND, hicon: Option<HICON>) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            ..Default::default()
        };
        if let Some(icon) = hicon {
            nid.uFlags |= NIF_ICON;
            nid.hIcon = icon;
        }
        for (slot, ch) in nid.szTip.iter_mut().zip("roamwall".encode_utf16()) {
            *slot = ch;
        }
        nid
    }

    /// # Safety
    /// `hwnd` must be a valid daemon window handle owned by the current thread.
    unsafe fn add_tray_icon(hwnd: HWND, hicon: Option<HICON>) {
        let nid = build_notify_data(hwnd, hicon);
        // SAFETY: `nid` is fully initialized with valid `cbSize` and `hWnd`.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    /// # Safety
    /// `hwnd` must be a valid daemon window handle previously passed to `add_tray_icon`.
    unsafe fn remove_tray_icon(hwnd: HWND) {
        let nid = build_notify_data(hwnd, None);
        // SAFETY: `nid` identifies the registered tray icon for `hwnd`.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    /// # Safety
    /// `hwnd` must be a valid daemon window handle on the calling UI thread, and
    /// `STATE` must not be borrowed while `TrackPopupMenu` runs its modal loop.
    unsafe fn show_context_menu(hwnd: HWND, locked: bool) {
        // SAFETY: `CreatePopupMenu` returns a fresh menu handle destroyed before returning.
        let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        let toggle_label = if locked {
            w!("Unlock work mode")
        } else {
            w!("Lock work mode")
        };
        // SAFETY: `hmenu` and `hwnd` are valid; `PostMessageW(WM_NULL)` follows KB135788.
        unsafe {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TOGGLE, toggle_label);
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_REROLL, w!("Next wallpaper"));
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_SYNC, w!("Sync collection"));
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_QUIT, w!("Quit"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                hmenu,
                TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(hmenu);
        }
    }

    fn reset_rotate_timer(hwnd: HWND, rotate_ms: u32) {
        // SAFETY: `hwnd` is the daemon window on this thread.
        unsafe {
            let _ = KillTimer(hwnd, TIMER_ROTATE);
            SetTimer(hwnd, TIMER_ROTATE, rotate_ms.max(60_000), None);
        }
    }

    fn schedule_net_debounce(hwnd: HWND, delay_ms: u32) {
        // SAFETY: `hwnd` is the daemon window on this thread.
        unsafe {
            SetTimer(hwnd, TIMER_NET_DEBOUNCE, delay_ms, None);
        }
    }

    fn force_work_if_configured() {
        STATE.with(|cell| {
            if let Ok(guard) = cell.try_borrow()
                && let Some(st) = guard.as_ref()
                && st.engine.cfg.revert_on_lock_or_sleep
            {
                let _ = st.engine.force_work();
            }
        });
    }

    fn handle_hotkey(hwnd: HWND, id: i32) {
        STATE.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut()
                && let Some(st) = guard.as_mut()
            {
                if id == HOTKEY_TOGGLE {
                    let _ = st.engine.toggle_lock();
                } else if id == HOTKEY_REROLL
                    && st.engine.reroll_personal(true).ok().flatten().is_some()
                {
                    reset_rotate_timer(hwnd, st.rotate_ms);
                }
            }
        });
    }

    fn handle_timer(hwnd: HWND, timer_id: usize) {
        if timer_id == TIMER_NET_DEBOUNCE {
            // SAFETY: `hwnd` is the daemon window on this thread.
            unsafe {
                let _ = KillTimer(hwnd, TIMER_NET_DEBOUNCE);
            }
            let mut busy = false;
            STATE.with(|cell| match cell.try_borrow_mut() {
                Ok(mut guard) => {
                    if let Some(st) = guard.as_mut() {
                        let before = st.engine.current_wallpaper().ok();
                        let _ = st.engine.apply_for_network();
                        let after = st.engine.current_wallpaper().ok();
                        if before != after {
                            reset_rotate_timer(hwnd, st.rotate_ms);
                        }
                    }
                }
                Err(_) => {
                    busy = true;
                }
            });
            if busy {
                schedule_net_debounce(hwnd, 500);
            }
        } else if timer_id == TIMER_ROTATE {
            STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(st) = guard.as_mut()
                {
                    let _ = st.engine.reroll_personal(true);
                }
            });
        }
    }

    fn handle_command(hwnd: HWND, cmd: usize) {
        let mut should_quit = false;
        STATE.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut()
                && let Some(st) = guard.as_mut()
            {
                match cmd {
                    CMD_TOGGLE => {
                        let _ = st.engine.toggle_lock();
                    }
                    CMD_REROLL => {
                        if st.engine.reroll_personal(true).ok().flatten().is_some() {
                            reset_rotate_timer(hwnd, st.rotate_ms);
                        }
                    }
                    CMD_SYNC => {
                        let cfg = st.engine.cfg.clone();
                        thread::spawn(move || {
                            let _ = imaging::sync_16x9(&cfg, false);
                        });
                    }
                    CMD_QUIT => {
                        should_quit = true;
                    }
                    _ => {}
                }
            }
        });
        if should_quit {
            // SAFETY: signals the current thread's `GetMessageW` loop to exit cleanly.
            unsafe { PostQuitMessage(0) };
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_HOTKEY => {
                handle_hotkey(hwnd, wparam.0 as i32);
                return LRESULT(0);
            }
            WM_NET_CHANGE => {
                schedule_net_debounce(hwnd, 1500);
                return LRESULT(0);
            }
            WM_TIMER => {
                handle_timer(hwnd, wparam.0);
                return LRESULT(0);
            }
            WM_TRAY_ICON => {
                let event = (lparam.0 & 0xFFFF) as u32;
                if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                    let locked = STATE.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|g| g.as_ref().map(|st| st.engine.is_locked()))
                            .unwrap_or(false)
                    });
                    // SAFETY: `STATE` borrow was dropped above before opening the modal menu.
                    unsafe { show_context_menu(hwnd, locked) };
                }
                return LRESULT(0);
            }
            WM_COMMAND => {
                handle_command(hwnd, wparam.0 & 0xFFFF);
                return LRESULT(0);
            }
            WM_QUERYENDSESSION => {
                force_work_if_configured();
                return LRESULT(1);
            }
            WM_ENDSESSION => {
                if wparam.0 != 0 {
                    force_work_if_configured();
                }
                return LRESULT(0);
            }
            WM_POWERBROADCAST => {
                let ev = wparam.0 as u32;
                if ev == PBT_APMSUSPEND || ev == PBT_APMRESUMEAUTOMATIC {
                    force_work_if_configured();
                    if ev == PBT_APMRESUMEAUTOMATIC {
                        schedule_net_debounce(hwnd, 2500);
                    }
                }
                return LRESULT(1);
            }
            WM_WTSSESSION_CHANGE => {
                let ev = wparam.0 as u32;
                if ev == WTS_SESSION_LOCK {
                    force_work_if_configured();
                } else if ev == WTS_SESSION_UNLOCK {
                    schedule_net_debounce(hwnd, 1500);
                }
                return LRESULT(0);
            }
            _ => {
                let is_taskbar_restart = STATE.with(|cell| {
                    cell.try_borrow().ok().and_then(|guard| {
                        guard.as_ref().and_then(|st| {
                            if st.taskbar_created_msg != 0 && msg == st.taskbar_created_msg {
                                Some(st.tray_icon)
                            } else {
                                None
                            }
                        })
                    })
                });
                if let Some(icon) = is_taskbar_restart {
                    // SAFETY: `hwnd` is valid and `TaskbarCreated` requires re-adding the tray icon.
                    unsafe { add_tray_icon(hwnd, icon) };
                    return LRESULT(0);
                }
            }
        }
        // SAFETY: forwards unhandled window messages to the default Win32 procedure.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub fn run(mut engine: Engine) -> Result<(), String> {
        // SAFETY: called once before creating any windows on the UI thread.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let _ = engine.force_work();
        let _ = engine.apply_for_network();
        spawn_folder_watcher(engine.cfg.clone());

        // SAFETY: `PCWSTR::null()` queries the current executable module handle.
        let hinstance = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
        let class_name = w!("RoamwallDaemonWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        // SAFETY: `wc` holds a static class name and valid `wnd_proc` callback.
        unsafe {
            RegisterClassW(&wc);
        }

        // SAFETY: `class_name` was registered above with `hinstance`.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("roamwall"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND(ptr::null_mut()),
                None,
                hinstance,
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

        let tray_icon = create_tray_hicon();
        // SAFETY: static null-terminated UTF-16 message name.
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let hotkeys_enabled = engine.cfg.hotkeys_enabled;
        let rotate_ms = (engine.cfg.rotate_minutes.max(1) as u32).saturating_mul(60_000);

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(DaemonState {
                engine,
                rotate_ms,
                tray_icon,
                taskbar_created_msg,
            });
        });

        let mut net_handle = HANDLE::default();
        // SAFETY: `hwnd` is valid on this thread; `net_handle` is canceled before `DestroyWindow`.
        unsafe {
            add_tray_icon(hwnd, tray_icon);
            let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
            if hotkeys_enabled {
                let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
                let _ = RegisterHotKey(hwnd, HOTKEY_TOGGLE, mods, u32::from(VK_F9.0));
                let _ = RegisterHotKey(hwnd, HOTKEY_REROLL, mods, u32::from(VK_F10.0));
            }
            let _ = NotifyIpInterfaceChange(
                AF_INET,
                Some(ip_change_cb),
                Some(hwnd.0 as *const c_void),
                false,
                &mut net_handle,
            );
            SetTimer(hwnd, TIMER_ROTATE, rotate_ms, None);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND(ptr::null_mut()), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if !net_handle.is_invalid() && !net_handle.0.is_null() {
                let _ = CancelMibChangeNotify2(net_handle);
            }
            let _ = KillTimer(hwnd, TIMER_ROTATE);
            let _ = KillTimer(hwnd, TIMER_NET_DEBOUNCE);
            if hotkeys_enabled {
                let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE);
                let _ = UnregisterHotKey(hwnd, HOTKEY_REROLL);
            }
            let _ = WTSUnRegisterSessionNotification(hwnd);
            remove_tray_icon(hwnd);
            if let Some(icon) = tray_icon {
                let _ = DestroyIcon(icon);
            }
            let _ = DestroyWindow(hwnd);
        }

        STATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        Ok(())
    }
}
