use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::platform::PlatformBackend;
use crate::shuffle::{Rng, ShuffleState};

const STATE_FILE: &str = ".roamwall-state.toml";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct PersistedState {
    work_locked: bool,
    queue: Vec<String>,
    known: Vec<String>,
}

/// Coordinates wallpaper profile transitions, work lock, and persistent Smart Shuffle state.
pub struct Engine {
    pub cfg: Config,
    backend: Box<dyn PlatformBackend>,
    state_dir: PathBuf,
    rng: Rng,
}

impl Engine {
    pub fn new(cfg: Config, backend: Box<dyn PlatformBackend>) -> Self {
        let state_dir = if !cfg.cache_dir.trim().is_empty() {
            PathBuf::from(&cfg.cache_dir)
        } else {
            PathBuf::from(".")
        };
        Self {
            cfg,
            backend,
            state_dir,
            rng: Rng::from_clock(),
        }
    }

    fn state_path(&self) -> PathBuf {
        self.state_dir.join(STATE_FILE)
    }

    pub fn is_locked(&self) -> bool {
        self.load_state().work_locked
    }

    pub fn is_home_network(&self) -> bool {
        self.backend.is_home_network(&self.cfg.gateway_macs)
    }

    pub fn current_wallpaper(&self) -> Result<String, String> {
        self.backend.current_wallpaper()
    }

    pub fn force_work(&self) -> Result<(), String> {
        if !self.cfg.work_wallpaper.trim().is_empty() {
            self.backend.set_wallpaper(&self.cfg.work_wallpaper)?;
        }
        let _ = self.backend.set_taskbar_autohide(false);
        Ok(())
    }

    /// Toggle manual work lock. Returns `true` if now locked (work mode enforced).
    pub fn toggle_lock(&mut self) -> Result<bool, String> {
        let mut state = self.load_state();
        state.work_locked = !state.work_locked;
        self.save_state(&state)?;
        if state.work_locked {
            self.force_work()?;
            Ok(true)
        } else {
            let _ = self.apply_for_network()?;
            Ok(false)
        }
    }

    /// Evaluate network + lock state and enforce the matching profile.
    /// Returns `Ok(true)` if personal mode is active, `Ok(false)` if work mode is active.
    pub fn apply_for_network(&mut self) -> Result<bool, String> {
        if self.is_locked() || !self.is_home_network() {
            self.force_work()?;
            return Ok(false);
        }

        let current = self.backend.current_wallpaper().unwrap_or_default();
        if self.is_personal_wallpaper(&current) {
            if self.cfg.hide_taskbar_on_personal {
                let _ = self.backend.set_taskbar_autohide(true);
            }
            return Ok(true);
        }

        if self.pick_and_apply_next()?.is_some() {
            Ok(true)
        } else {
            self.force_work()?;
            Ok(false)
        }
    }

    /// Advance to the next smart-shuffled personal wallpaper if currently in personal mode.
    pub fn reroll_personal(
        &mut self,
        require_active_personal: bool,
    ) -> Result<Option<String>, String> {
        if self.is_locked() {
            return Ok(None);
        }
        if require_active_personal {
            let current = self.backend.current_wallpaper().unwrap_or_default();
            if !self.is_personal_wallpaper(&current) {
                return Ok(None);
            }
        } else if !self.is_home_network() {
            self.force_work()?;
            return Ok(None);
        }
        self.pick_and_apply_next()
    }

    fn is_personal_wallpaper(&self, path: &str) -> bool {
        if self.cfg.cache_dir.trim().is_empty() || path.is_empty() {
            return false;
        }
        let prefix = self.cfg.cache_dir.trim_end_matches(['\\', '/']);
        path.len() > prefix.len()
            && path[..prefix.len()].eq_ignore_ascii_case(prefix)
            && matches!(path.as_bytes()[prefix.len()], b'\\' | b'/')
    }

    fn pick_and_apply_next(&mut self) -> Result<Option<String>, String> {
        let cache_dir = Path::new(&self.cfg.cache_dir);
        if !cache_dir.is_dir() {
            return Ok(None);
        }

        let mut pool: Vec<String> = fs::read_dir(cache_dir)
            .map_err(|e| format!("failed to read cache_dir: {e}"))?
            .flatten()
            .filter_map(|entry| {
                let p = entry.path();
                if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("jpg") {
                    p.file_name().and_then(|n| n.to_str()).map(String::from)
                } else {
                    None
                }
            })
            .collect();
        pool.sort();
        if pool.is_empty() {
            return Ok(None);
        }

        let mut persisted = self.load_state();
        let mut shuffle = ShuffleState {
            queue: persisted.queue,
            known: persisted.known.into_iter().collect::<HashSet<_>>(),
        };
        let current_name = self.backend.current_wallpaper().ok().and_then(|p| {
            Path::new(&p)
                .file_name()
                .and_then(|n| n.to_str())
                .map(String::from)
        });

        let Some(pick_name) = shuffle.next(&pool, current_name.as_deref(), &mut self.rng) else {
            return Ok(None);
        };
        let mut known_sorted: Vec<String> = shuffle.known.into_iter().collect();
        known_sorted.sort_unstable();
        persisted.queue = shuffle.queue;
        persisted.known = known_sorted;
        let _ = self.save_state(&persisted);

        let full = cache_dir.join(&pick_name);
        let full_str = full.to_string_lossy().into_owned();
        self.backend.set_wallpaper(&full_str)?;
        if self.cfg.hide_taskbar_on_personal {
            let _ = self.backend.set_taskbar_autohide(true);
        }
        Ok(Some(full_str))
    }

    fn load_state(&self) -> PersistedState {
        load_state_file(&self.state_path())
    }

    fn save_state(&self, state: &PersistedState) -> Result<(), String> {
        save_state_file(&self.state_path(), state)
    }
}

fn load_state_file(path: &Path) -> PersistedState {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| toml::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_state_file(path: &Path, state: &PersistedState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create state dir: {e}"))?;
    }
    let body = toml::to_string(state).map_err(|e| format!("failed to serialize state: {e}"))?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, body).map_err(|e| format!("failed to write temp state file: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("failed to replace state file: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_state_round_trip() {
        let dir = std::env::temp_dir().join(format!("roamwall-state-test-{}", std::process::id()));
        let path = dir.join(STATE_FILE);

        let original = PersistedState {
            work_locked: true,
            queue: vec!["a.jpg".into(), "b.jpg".into()],
            known: vec!["a.jpg".into(), "b.jpg".into(), "c.jpg".into()],
        };
        save_state_file(&path, &original).unwrap();
        let loaded = load_state_file(&path);
        assert_eq!(loaded, original);

        let _ = fs::remove_dir_all(&dir);
    }
}
