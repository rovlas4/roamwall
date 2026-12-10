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

    use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::NetworkManagement::IpHelper::{
        CancelMibChangeNotify2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, NotifyIpInterfaceChange,
    };
    use windows::Win32::Networking::WinSock::AF_INET;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_F9, VK_F10,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer,
        MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND, PostMessageW, PostQuitMessage, RegisterClassW,
        SetTimer, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ENDSESSION, WM_HOTKEY,
        WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_TIMER, WM_USER, WM_WTSSESSION_CHANGE, WNDCLASSW,
        WTS_SESSION_LOCK,
    };
    use windows::core::{PCWSTR, w};

    use super::spawn_folder_watcher;
    use crate::engine::Engine;
    use crate::imaging;

    const WM_NET_CHANGE: u32 = WM_USER + 1;
    const HOTKEY_TOGGLE: i32 = 1;
    const HOTKEY_REROLL: i32 = 2;
    const TIMER_ROTATE: usize = 1;
    const TIMER_TRAY_POLL: usize = 2;
    const TIMER_NET_DEBOUNCE: usize = 3;

    struct DaemonState {
        engine: Engine,
        rotate_ms: u32,
        id_toggle: MenuId,
        id_reroll: MenuId,
        id_sync: MenuId,
        id_quit: MenuId,
        _tray: Option<TrayIcon>,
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
            unsafe {
                let _ = PostMessageW(hwnd, WM_NET_CHANGE, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn build_tray_icon() -> Option<Icon> {
        let size = 16usize;
        let mut rgba = vec![0u8; size * size * 4];
        for y in 0..size {
            for x in 0..size {
                let idx = (y * size + x) * 4;
                let border = x == 0 || y == 0 || x == size - 1 || y == size - 1;
                let inner_accent = (4..12).contains(&x) && (4..12).contains(&y);
                let (r, g, b) = if border {
                    (30, 41, 59)
                } else if inner_accent {
                    (59, 130, 246)
                } else {
                    (15, 23, 42)
                };
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;
            }
        }
        Icon::from_rgba(rgba, size as u32, size as u32).ok()
    }

    fn reset_rotate_timer(hwnd: HWND, rotate_ms: u32) {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_ROTATE);
            SetTimer(hwnd, TIMER_ROTATE, rotate_ms.max(60_000), None);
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
                let id = wparam.0 as i32;
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        if id == HOTKEY_TOGGLE {
                            let _ = st.engine.toggle_lock();
                        } else if id == HOTKEY_REROLL
                            && st.engine.reroll_personal(true).ok().flatten().is_some()
                        {
                            reset_rotate_timer(hwnd, st.rotate_ms);
                        }
                    }
                });
                return LRESULT(0);
            }
            WM_NET_CHANGE => {
                unsafe {
                    SetTimer(hwnd, TIMER_NET_DEBOUNCE, 1500, None);
                }
                return LRESULT(0);
            }
            WM_TIMER => {
                let timer_id = wparam.0;
                if timer_id == TIMER_NET_DEBOUNCE {
                    unsafe {
                        let _ = KillTimer(hwnd, TIMER_NET_DEBOUNCE);
                    }
                    STATE.with(|cell| {
                        if let Some(st) = cell.borrow_mut().as_mut() {
                            let _ = st.engine.apply_for_network();
                            reset_rotate_timer(hwnd, st.rotate_ms);
                        }
                    });
                } else if timer_id == TIMER_ROTATE {
                    STATE.with(|cell| {
                        if let Some(st) = cell.borrow_mut().as_mut() {
                            let _ = st.engine.reroll_personal(true);
                        }
                    });
                } else if timer_id == TIMER_TRAY_POLL {
                    while let Ok(ev) = MenuEvent::receiver().try_recv() {
                        let mut should_quit = false;
                        STATE.with(|cell| {
                            if let Some(st) = cell.borrow_mut().as_mut() {
                                if ev.id == st.id_toggle {
                                    let _ = st.engine.toggle_lock();
                                } else if ev.id == st.id_reroll {
                                    if st.engine.reroll_personal(true).ok().flatten().is_some() {
                                        reset_rotate_timer(hwnd, st.rotate_ms);
                                    }
                                } else if ev.id == st.id_sync {
                                    let cfg = st.engine.cfg.clone();
                                    thread::spawn(move || {
                                        let _ = imaging::sync_16x9(&cfg, false);
                                    });
                                } else if ev.id == st.id_quit {
                                    should_quit = true;
                                }
                            }
                        });
                        if should_quit {
                            unsafe { PostQuitMessage(0) };
                            break;
                        }
                    }
                }
                return LRESULT(0);
            }
            WM_QUERYENDSESSION => {
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow().as_ref()
                        && st.engine.cfg.revert_on_lock_or_sleep
                    {
                        let _ = st.engine.force_work();
                    }
                });
                return LRESULT(1);
            }
            WM_ENDSESSION => {
                if wparam.0 != 0 {
                    STATE.with(|cell| {
                        if let Some(st) = cell.borrow().as_ref()
                            && st.engine.cfg.revert_on_lock_or_sleep
                        {
                            let _ = st.engine.force_work();
                        }
                    });
                }
                return LRESULT(0);
            }
            WM_POWERBROADCAST => {
                let ev = wparam.0 as u32;
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut()
                        && st.engine.cfg.revert_on_lock_or_sleep
                    {
                        if ev == PBT_APMSUSPEND {
                            let _ = st.engine.force_work();
                        } else if ev == PBT_APMRESUMEAUTOMATIC {
                            let _ = st.engine.force_work();
                            unsafe {
                                SetTimer(hwnd, TIMER_NET_DEBOUNCE, 2500, None);
                            }
                        }
                    }
                });
                return LRESULT(1);
            }
            WM_WTSSESSION_CHANGE => {
                if wparam.0 as u32 == WTS_SESSION_LOCK {
                    STATE.with(|cell| {
                        if let Some(st) = cell.borrow().as_ref()
                            && st.engine.cfg.revert_on_lock_or_sleep
                        {
                            let _ = st.engine.force_work();
                        }
                    });
                }
                return LRESULT(0);
            }
            _ => {}
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub fn run(mut engine: Engine) -> Result<(), String> {
        let _ = engine.force_work();
        let _ = engine.apply_for_network();
        spawn_folder_watcher(engine.cfg.clone());

        let hinstance = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
        let class_name = w!("RoamwallDaemonWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }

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

        let item_toggle = MenuItem::new("Toggle work lock", true, None);
        let item_reroll = MenuItem::new("Next wallpaper", true, None);
        let item_sync = MenuItem::new("Sync collection", true, None);
        let item_quit = MenuItem::new("Quit", true, None);

        let menu = Menu::new();
        let _ = menu.append(&item_toggle);
        let _ = menu.append(&item_reroll);
        let _ = menu.append(&item_sync);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let tray = build_tray_icon().and_then(|icon| {
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("roamwall")
                .with_icon(icon)
                .build()
                .ok()
        });

        let hotkeys_enabled = engine.cfg.hotkeys_enabled;
        let rotate_ms = (engine.cfg.rotate_minutes.max(1) as u32).saturating_mul(60_000);

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(DaemonState {
                engine,
                rotate_ms,
                id_toggle: item_toggle.id().clone(),
                id_reroll: item_reroll.id().clone(),
                id_sync: item_sync.id().clone(),
                id_quit: item_quit.id().clone(),
                _tray: tray,
            });
        });

        let mut net_handle = HANDLE::default();
        unsafe {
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
            SetTimer(hwnd, TIMER_TRAY_POLL, 200, None);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND(ptr::null_mut()), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if !net_handle.is_invalid() && !net_handle.0.is_null() {
                let _ = CancelMibChangeNotify2(net_handle);
            }
            let _ = KillTimer(hwnd, TIMER_ROTATE);
            let _ = KillTimer(hwnd, TIMER_TRAY_POLL);
            let _ = KillTimer(hwnd, TIMER_NET_DEBOUNCE);
            if hotkeys_enabled {
                let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE);
                let _ = UnregisterHotKey(hwnd, HOTKEY_REROLL);
            }
            let _ = WTSUnRegisterSessionNotification(hwnd);
            let _ = DestroyWindow(hwnd);
        }

        STATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        Ok(())
    }
}
