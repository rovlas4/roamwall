#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(windows)]
mod windows;

/// OS-specific operations for network detection, wallpaper control, and taskbar state.
pub trait PlatformBackend {
    fn is_home_network(&self, home_macs: &[String]) -> bool;
    fn current_wallpaper(&self) -> Result<String, String>;
    fn set_wallpaper(&self, path: &str) -> Result<(), String>;
    fn set_taskbar_autohide(&self, autohide: bool) -> Result<(), String>;
}

/// Normalize a MAC address to uppercase hyphen-separated format (`AA-BB-CC-DD-EE-FF`).
pub fn normalize_mac(mac: &str) -> String {
    mac.trim().replace(':', "-").to_ascii_uppercase()
}

pub fn current() -> Box<dyn PlatformBackend> {
    #[cfg(windows)]
    {
        Box::new(windows::WindowsBackend)
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(linux::LinuxBackend)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        compile_error!("roamwall only targets Windows and Linux")
    }
}
