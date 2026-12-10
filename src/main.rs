mod config;
mod daemon;
mod engine;
mod imaging;
mod platform;
mod shuffle;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use config::Config;
use engine::Engine;

#[derive(Parser)]
#[command(name = "roamwall", version, about)]
struct Cli {
    /// Path to configuration file
    #[arg(short, long, global = true, default_value = "config.toml")]
    config: PathBuf,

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

    let cfg = if cli.config.exists() {
        match Config::load(&cli.config) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("config error: {e}");
                return ExitCode::FAILURE;
            }
        }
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
            println!("config_loaded:     {}", cli.config.exists());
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
