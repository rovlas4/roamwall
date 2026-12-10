mod config;
mod daemon;
mod engine;
mod imaging;
mod platform;
mod shuffle;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use config::Config;
use engine::Engine;

#[derive(Parser)]
#[command(name = "roamwall", version, about)]
struct Cli {
    /// Path to configuration file
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Show loaded configuration and detected network state
    Status,
    /// Build 16:9 blurred wallpapers from personal_dir
    Sync {
        /// Rebuild all images even if cache is up to date
        #[arg(long)]
        force: bool,
    },
    /// Switch to next smart-shuffled personal wallpaper
    Reroll,
    /// Toggle work lock on/off
    Toggle,
    /// Run event-driven background listener with network, hotkeys, watcher, and tray
    Daemon,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let (config_path, explicit) = match cli.config {
        Some(path) => (path, true),
        None => (resolve_default_config_path(), false),
    };

    let config_loaded = config_path.is_file();
    let cfg = if config_loaded {
        match Config::load(&config_path) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("config error: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else if explicit {
        eprintln!("config error: {} not found", config_path.display());
        return ExitCode::FAILURE;
    } else {
        Config::default()
    };

    let mut engine = Engine::new(cfg, platform::current());

    match cli.command.unwrap_or(Command::Status) {
        Command::Status => {
            let is_home = engine.is_home_network();
            let current = engine
                .current_wallpaper()
                .unwrap_or_else(|e| format!("({e})"));
            println!("config_loaded:     {config_loaded}");
            if config_loaded {
                println!("config_path:       {}", config_path.display());
            }
            println!("work_lock:         {}", engine.is_locked());
            println!("home_network:      {is_home}");
            println!("gateway_macs:      {:?}", engine.cfg.gateway_macs);
            println!("current_wallpaper: {current}");
            ExitCode::SUCCESS
        }
        Command::Sync { force } => match imaging::sync_16x9(&engine.cfg, force) {
            Ok(n) => {
                println!("processed {n} images");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        Command::Reroll => match engine.reroll_personal(false) {
            Ok(Some(path)) => {
                println!("{path}");
                ExitCode::SUCCESS
            }
            Ok(None) => {
                println!("work mode active; skipped reroll");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        Command::Toggle => match engine.toggle_lock() {
            Ok(locked) => {
                println!("work_lock: {locked}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        Command::Daemon => match daemon::run(engine) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn default_config_candidates() -> Vec<PathBuf> {
    let mut candidates = vec![PathBuf::from("config.toml")];
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("config.toml"));
    }
    #[cfg(windows)]
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(local_app_data)
                .join("roamwall")
                .join("config.toml"),
        );
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            candidates.push(PathBuf::from(xdg).join("roamwall").join("config.toml"));
        } else if let Ok(home) = env::var("HOME") {
            candidates.push(
                PathBuf::from(home)
                    .join(".config")
                    .join("roamwall")
                    .join("config.toml"),
            );
        }
    }
    candidates
}

fn resolve_default_config_path() -> PathBuf {
    let candidates = default_config_candidates();
    pick_first_existing(&candidates).unwrap_or_else(|| PathBuf::from("config.toml"))
}

fn pick_first_existing(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.is_file()).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    #[test]
    fn picks_first_existing_config_candidate() {
        let dir = env::temp_dir().join(format!("roamwall-cfg-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("missing.toml");
        let existing = dir.join("config.toml");
        fs::write(&existing, "rotate_minutes = 10\n").unwrap();

        let picked = pick_first_existing(&[missing, existing.clone()]);
        assert_eq!(picked.as_deref(), Some(Path::new(&existing)));

        let _ = fs::remove_dir_all(&dir);
    }
}
