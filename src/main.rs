//! rsko — a modern GPU-accelerated terminal emulator for Wayland and Windows.
//!
//! SPDX-License-Identifier: MPL-2.0

mod app;
mod config;
mod font;
mod pty;
mod renderer;
mod search;
mod term;
mod theme;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use winit::event_loop::{ControlFlow, EventLoop};

use app::{App, LaunchOptions};
use config::Config;
use pty::UserEvent;

#[derive(Parser, Debug)]
#[command(
    name = "rsko",
    version,
    about = "A modern, GPU-accelerated terminal emulator for Wayland and Windows",
    long_about = "rsko (rs + neko) is a GPU-accelerated terminal emulator written in Rust.\n\
It features unlimited scrollback, proven-crisp FreeType typography, programming\n\
ligatures, incremental find, smooth cursor/scroll animations and a TOML config."
)]
struct Cli {
    /// Path to a TOML configuration file (default: platform config dir, e.g.
    /// ~/.config/rsko/rsko.toml on Linux or %APPDATA%\rsko\rsko.toml on Windows)
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Working directory for the shell
    #[arg(short = 'C', long = "working-directory", value_name = "DIR")]
    working_directory: Option<PathBuf>,

    /// Command to run instead of the default shell (everything after -e)
    #[arg(
        short = 'e',
        long = "command",
        value_name = "COMMAND",
        num_args = 1..,
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    command: Vec<String>,
}

fn main() -> ExitCode {
    #[cfg(windows)]
    if let Some(code) = pty::run_conpty_helper() {
        std::process::exit(code);
    }

    let default_filter = "rsko=info";
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_filter))
        .format_timestamp(None)
        .init();

    let cli = Cli::parse();
    let config = match Config::load(cli.config.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("rsko: {e:#}");
            return ExitCode::from(1);
        }
    };
    if let Some(dir) = &cli.working_directory {
        if !dir.is_dir() {
            eprintln!("rsko: working directory does not exist: {}", dir.display());
            return ExitCode::from(1);
        }
    }
    // Validate the color configuration early for a friendly error.
    if let Err(e) = theme::Theme::from_config(&config.colors) {
        eprintln!("rsko: invalid colors: {e:#}");
        return ExitCode::from(1);
    }

    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(e) => {
            eprintln!("rsko: failed to create event loop: {e}");
            return ExitCode::from(1);
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let launch = LaunchOptions {
        cwd: cli.working_directory,
        command: cli.command,
    };
    let config_path = config::resolve_path(cli.config.as_deref());
    let mut app = App::new(config, config_path, launch, proxy);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("rsko: event loop error: {e}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
