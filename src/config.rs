use std::fs;
use std::path::Path;

use serde::Deserialize;

/// Runtime configuration loaded from `config.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub gateway_macs: Vec<String>,
    pub work_wallpaper: String,
    pub personal_dir: String,
    pub cache_dir: String,
    pub upscaler_bin: Option<String>,
    pub rotate_minutes: u64,
    pub cooldown_minutes: u64,
    pub min_width: u32,
    pub min_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub blur_radius: u32,
    pub bg_brightness: f32,
    pub hide_taskbar_on_personal: bool,
    pub revert_on_lock_or_sleep: bool,
    pub hotkeys_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            gateway_macs: Vec::new(),
            work_wallpaper: String::new(),
            personal_dir: String::new(),
            cache_dir: String::new(),
            upscaler_bin: None,
            rotate_minutes: 15,
            cooldown_minutes: 5,
            min_width: 1920,
            min_height: 1080,
            max_width: 3840,
            max_height: 2160,
            blur_radius: 18,
            bg_brightness: 0.85,
            hide_taskbar_on_personal: true,
            revert_on_lock_or_sleep: true,
            hotkeys_enabled: true,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        Self::parse(&raw)
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        toml::from_str(raw).map_err(|e| format!("invalid config: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example_config() {
        let raw = include_str!("../config.example.toml");
        let cfg = Config::parse(raw).expect("example config should parse");
        assert_eq!(cfg.gateway_macs, vec!["AA-BB-CC-DD-EE-FF"]);
        assert_eq!(cfg.rotate_minutes, 15);
        assert_eq!(cfg.min_width, 1920);
        assert_eq!(cfg.max_width, 3840);
        assert_eq!(cfg.max_height, 2160);
        assert!(cfg.hide_taskbar_on_personal);
        assert!(cfg.revert_on_lock_or_sleep);
        assert_eq!(cfg.upscaler_bin, None);
    }

    #[test]
    fn rejects_unknown_keys() {
        let err = Config::parse("unknown_key = 123").unwrap_err();
        assert!(err.contains("unknown_key"));
    }
}
