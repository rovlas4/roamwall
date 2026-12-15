use std::ffi::{OsStr, c_void};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfEntry2, GetIpForwardTable2, GetIpNetTable2, MIB_IF_ROW2,
    MIB_IPFORWARD_TABLE2, MIB_IPNET_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::{IfOperStatusUp, MediaConnectStateConnected};
use windows::Win32::Networking::WinSock::{AF_INET, NlnsUnreachable};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_ENUMERATE_SUB_KEYS, KEY_SET_VALUE, REG_SZ, RegCloseKey,
    RegEnumKeyExW, RegOpenKeyExW, RegSetValueExW,
};
use windows::Win32::UI::Shell::{
    ABM_GETSTATE, ABM_SETSTATE, APPBARDATA, DesktopWallpaper, IDesktopWallpaper, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
use windows::core::{PCWSTR, PWSTR, w};

use super::{PlatformBackend, normalize_mac};

/// Windows backend using Win32 IP Helper API, `IDesktopWallpaper` COM,
/// Virtual Desktop registry sync, and `SHAppBarMessage`.
pub struct WindowsBackend;

/// RAII guard for tables allocated by `GetIpForwardTable2` / `GetIpNetTable2`.
struct MibTableGuard(*mut c_void);

impl Drop for MibTableGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: pointer was allocated by Win32 IP Helper and is freed exactly once.
            unsafe { FreeMibTable(self.0) };
        }
    }
}

/// RAII guard for registry handles opened via `RegOpenKeyExW`.
struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid open HKEY owned exclusively by this guard.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn ensure_com() {
    // SAFETY: `CoInitializeEx` is safe to call repeatedly on the current thread;
    // `RPC_E_CHANGED_MODE` or `S_FALSE` are benign when COM is already initialized.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

fn is_interface_connected(if_index: u32) -> bool {
    let mut row = MIB_IF_ROW2 {
        InterfaceIndex: if_index,
        ..Default::default()
    };
    // SAFETY: `row` is a zero-initialized `MIB_IF_ROW2` with `InterfaceIndex` populated.
    let res = unsafe { GetIfEntry2(&mut row) };
    res == ERROR_SUCCESS
        && row.OperStatus == IfOperStatusUp
        && row.MediaConnectState == MediaConnectStateConnected
}

/// Detect the MAC address (`AA-BB-CC-DD-EE-FF`) of the active IPv4 default gateway.
pub fn active_gateway_mac() -> Option<String> {
    let mut route_ptr: *mut MIB_IPFORWARD_TABLE2 = ptr::null_mut();
    // SAFETY: `route_ptr` receives a Win32-allocated table freed by `MibTableGuard`.
    let route_res = unsafe { GetIpForwardTable2(AF_INET, &mut route_ptr) };
    if route_res != ERROR_SUCCESS || route_ptr.is_null() {
        return None;
    }
    let _route_guard = MibTableGuard(route_ptr.cast());

    // SAFETY: `route_ptr` is non-null and initialized with `NumEntries` contiguous rows.
    let rows = unsafe {
        let count = (*route_ptr).NumEntries as usize;
        std::slice::from_raw_parts((*route_ptr).Table.as_ptr(), count)
    };
    let mut best_route: Option<(u32, u32, u32)> = None; // (metric, if_index, gw_ipv4_u32)
    for r in rows {
        if r.DestinationPrefix.PrefixLength != 0 || !is_interface_connected(r.InterfaceIndex) {
            continue;
        }
        // SAFETY: `GetIpForwardTable2(AF_INET, ...)` returns IPv4 rows, so `Ipv4` union variant is active.
        let gw = unsafe { r.NextHop.Ipv4.sin_addr.S_un.S_addr };
        if gw == 0 {
            continue;
        }
        if best_route.is_none_or(|(best_metric, _, _)| r.Metric < best_metric) {
            best_route = Some((r.Metric, r.InterfaceIndex, gw));
        }
    }

    let (_, if_index, gw_ip) = best_route?;

    let mut net_ptr: *mut MIB_IPNET_TABLE2 = ptr::null_mut();
    // SAFETY: `net_ptr` receives a Win32-allocated table freed by `MibTableGuard`.
    let net_res = unsafe { GetIpNetTable2(AF_INET, &mut net_ptr) };
    if net_res != ERROR_SUCCESS || net_ptr.is_null() {
        return None;
    }
    let _net_guard = MibTableGuard(net_ptr.cast());

    // SAFETY: `net_ptr` is non-null and initialized with `NumEntries` contiguous rows.
    let net_rows = unsafe {
        let count = (*net_ptr).NumEntries as usize;
        std::slice::from_raw_parts((*net_ptr).Table.as_ptr(), count)
    };
    for row in net_rows {
        // SAFETY: `GetIpNetTable2(AF_INET, ...)` returns IPv4 neighbor entries.
        let addr = unsafe { row.Address.Ipv4.sin_addr.S_un.S_addr };
        if row.InterfaceIndex == if_index
            && addr == gw_ip
            && row.State != NlnsUnreachable
            && row.PhysicalAddressLength == 6
        {
            let b = &row.PhysicalAddress[..6];
            return Some(format!(
                "{:02X}-{:02X}-{:02X}-{:02X}-{:02X}-{:02X}",
                b[0], b[1], b[2], b[3], b[4], b[5]
            ));
        }
    }
    None
}

fn sync_virtual_desktop_wallpapers(path: &str) {
    let root_path =
        w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops\Desktops");
    let mut root_key = HKEY::default();
    // SAFETY: `root_path` is a null-terminated UTF-16 literal; handle is closed by `RegKeyGuard`.
    let open_res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            root_path,
            0,
            KEY_ENUMERATE_SUB_KEYS,
            &mut root_key,
        )
    };
    if open_res != ERROR_SUCCESS {
        return;
    }
    let _root_guard = RegKeyGuard(root_key);

    let wide_val = to_wide(path);
    // SAFETY: `wide_val` is valid for `wide_val.len() * 2` initialized bytes and `u8` has alignment 1.
    let val_bytes =
        unsafe { std::slice::from_raw_parts(wide_val.as_ptr().cast::<u8>(), wide_val.len() * 2) };

    let mut idx = 0u32;
    loop {
        let mut name_buf = [0u16; 128];
        let mut name_len = name_buf.len() as u32;
        // SAFETY: `name_buf` is writable for `name_len` UTF-16 code units and `root_key` is open.
        let enum_res = unsafe {
            RegEnumKeyExW(
                root_key,
                idx,
                PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                PWSTR::null(),
                None,
                None,
            )
        };
        if enum_res != ERROR_SUCCESS {
            break;
        }
        idx += 1;

        let mut sub_key = HKEY::default();
        // SAFETY: `RegEnumKeyExW` null-terminates `name_buf` on `ERROR_SUCCESS`.
        let sub_res = unsafe {
            RegOpenKeyExW(
                root_key,
                PCWSTR(name_buf.as_ptr()),
                0,
                KEY_SET_VALUE,
                &mut sub_key,
            )
        };
        if sub_res == ERROR_SUCCESS {
            let _sub_guard = RegKeyGuard(sub_key);
            // SAFETY: `sub_key` is open with `KEY_SET_VALUE` and `val_bytes` is null-terminated UTF-16.
            unsafe {
                let _ = RegSetValueExW(sub_key, w!("Wallpaper"), 0, REG_SZ, Some(val_bytes));
            }
        }
    }
}

impl PlatformBackend for WindowsBackend {
    fn is_home_network(&self, home_macs: &[String]) -> bool {
        if home_macs.is_empty() {
            return false;
        }
        let Some(mac) = active_gateway_mac() else {
            return false;
        };
        home_macs.iter().any(|m| normalize_mac(m) == mac)
    }

    fn current_wallpaper(&self) -> Result<String, String> {
        ensure_com();
        // SAFETY: COM is initialized on this thread; `GetWallpaper` allocates a CoTaskMem string freed below.
        unsafe {
            let dw: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
                .map_err(|e| format!("CoCreateInstance(DesktopWallpaper) failed: {e}"))?;
            let pwstr = dw
                .GetWallpaper(PCWSTR::null())
                .map_err(|e| format!("IDesktopWallpaper::GetWallpaper failed: {e}"))?;
            let path = pwstr.to_string().unwrap_or_default();
            if !pwstr.0.is_null() {
                CoTaskMemFree(Some(pwstr.0.cast()));
            }
            Ok(path)
        }
    }

    fn set_wallpaper(&self, path: &str) -> Result<(), String> {
        if path.trim().is_empty() {
            return Err("wallpaper path is empty".into());
        }
        sync_virtual_desktop_wallpapers(path);
        ensure_com();
        let current = self.current_wallpaper().unwrap_or_default();
        if current.eq_ignore_ascii_case(path) {
            return Ok(());
        }
        let wide = to_wide(path);
        // SAFETY: COM is initialized and `wide` is null-terminated UTF-16 alive for the duration of `SetWallpaper`.
        unsafe {
            let dw: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
                .map_err(|e| format!("CoCreateInstance(DesktopWallpaper) failed: {e}"))?;
            dw.SetWallpaper(PCWSTR::null(), PCWSTR(wide.as_ptr()))
                .map_err(|e| format!("IDesktopWallpaper::SetWallpaper failed: {e}"))
        }
    }

    fn set_taskbar_autohide(&self, autohide: bool) -> Result<(), String> {
        // SAFETY: `APPBARDATA` has `cbSize` set and `hwnd` is a valid taskbar handle returned by `FindWindowW`.
        unsafe {
            let hwnd = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
                .map_err(|e| format!("FindWindowW(Shell_TrayWnd) failed: {e}"))?;
            let mut abd = APPBARDATA {
                cbSize: size_of::<APPBARDATA>() as u32,
                hWnd: hwnd,
                lParam: LPARAM(if autohide { 1 } else { 0 }),
                ..Default::default()
            };
            let current = SHAppBarMessage(ABM_GETSTATE, &mut abd) & 1;
            let desired = usize::from(autohide);
            if current != desired {
                SHAppBarMessage(ABM_SETSTATE, &mut abd);
            }
            Ok(())
        }
    }
}
