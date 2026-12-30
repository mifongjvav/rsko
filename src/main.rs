//! rsko — a modern GPU-accelerated terminal emulator for Wayland and Windows.
//!
//! SPDX-License-Identifier: MPL-2.0

mod app;
mod config;
#[cfg(target_os = "linux")]
mod desktop;
#[cfg(not(target_arch = "wasm32"))]
mod extensions;
#[cfg(target_arch = "wasm32")]
#[path = "extensions_wasm.rs"]
mod extensions;
#[cfg(not(target_arch = "wasm32"))]
mod font;
#[cfg(target_arch = "wasm32")]
#[path = "font_wasm.rs"]
mod font;
mod keybindings;
#[cfg(not(target_arch = "wasm32"))]
mod pty;
#[cfg(target_arch = "wasm32")]
#[path = "pty_wasm.rs"]
mod pty;
mod renderer;
mod search;
#[cfg(unix)]
mod server;
#[cfg(unix)]
mod tab_transfer;
mod term;
mod theme;

use std::path::PathBuf;
#[cfg(not(target_arch = "wasm32"))]
use std::process::ExitCode;

#[cfg(not(target_arch = "wasm32"))]
use clap::Parser;
use winit::event_loop::{ControlFlow, EventLoop};

use app::{App, LaunchOptions};
use config::Config;
use pty::UserEvent;

#[cfg(not(target_arch = "wasm32"))]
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

    /// Run as a persistent foreground Unix server: preload config/fonts and
    /// open a window in a forked process for each client invocation (normally
    /// auto-started in the background by a regular rsko launch)
    #[arg(long, conflicts_with_all = ["working_directory", "command"])]
    server: bool,

    /// Override the Unix socket path used for server/client communication
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,

    /// Internal: receive a tab transferred from another rsko window
    #[cfg(unix)]
    #[arg(long, hide = true, value_name = "SOCKET")]
    import_tab: Option<PathBuf>,
}

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static WEB_PROXY: std::cell::RefCell<Option<winit::event_loop::EventLoopProxy<UserEvent>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn send_web_event(event: UserEvent) {
    WEB_PROXY.with(|slot| {
        if let Some(proxy) = slot.borrow().as_ref() {
            let _ = proxy.send_event(event);
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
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

    if let Some(dir) = &cli.working_directory {
        if !dir.is_dir() {
            eprintln!("rsko: working directory does not exist: {}", dir.display());
            return ExitCode::from(1);
        }
    }

    #[cfg(unix)]
    if let Some(import_sock) = cli.import_tab.clone() {
        let config = match Config::load(cli.config.as_deref()) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("rsko: {e:#}");
                return ExitCode::from(1);
            }
        };
        let config_path = config::resolve_path(cli.config.as_deref());
        match tab_transfer::receive_from(&import_sock).and_then(|(data, fd, pid)| {
            match term::Terminal::decode_state(&data) {
                Ok(terminal) => Ok(app::ImportedTab { terminal, fd, pid }),
                Err(e) => {
                    tab_transfer::close_fd(fd);
                    Err(e)
                }
            }
        }) {
            Ok(imported) => {
                let launch = LaunchOptions {
                    cwd: None,
                    command: Vec::new(),
                };
                return match run_gui(config, config_path, launch, None, Some(imported)) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("rsko: {e:#}");
                        ExitCode::from(1)
                    }
                };
            }
            Err(e) => {
                eprintln!("rsko: import tab: {e:#}");
                return ExitCode::from(1);
            }
        }
    }

    #[cfg(unix)]
    {
        let socket = server::socket_path(cli.socket.as_deref());
        if cli.server {
            if let Err(e) = server::run_server(&socket, cli.config.as_deref()) {
                eprintln!("rsko: server: {e:#}");
                return ExitCode::from(1);
            }
            return ExitCode::SUCCESS;
        }
        if let Some(code) = server::try_client(
            &socket,
            cli.config.as_deref(),
            cli.working_directory.as_deref(),
            &cli.command,
        ) {
            return code;
        }
    }
    #[cfg(not(unix))]
    if cli.server || cli.socket.is_some() {
        eprintln!("rsko: --server/--socket are only supported on Unix");
        return ExitCode::from(1);
    }

    let config = match Config::load(cli.config.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("rsko: {e:#}");
            return ExitCode::from(1);
        }
    };
    let config_path = config::resolve_path(cli.config.as_deref());
    let launch = LaunchOptions {
        cwd: cli.working_directory,
        command: cli.command,
    };
    match run_gui(config, config_path, launch, None, None) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rsko: {e:#}");
            ExitCode::from(1)
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod web_entry {
    use super::*;
    use wasm_bindgen::prelude::*;

    struct ConsoleLogger;

    impl log::Log for ConsoleLogger {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.level() <= log::Level::Info
        }
        fn log(&self, record: &log::Record) {
            if !self.enabled(record.metadata()) {
                return;
            }
            if record.level() <= log::Level::Warn {
                web_sys::console::warn_1(&JsValue::from_str(&format!("{}", record.args())));
            } else {
                web_sys::console::log_1(&JsValue::from_str(&format!("{}", record.args())));
            }
        }
        fn flush(&self) {}
    }

    static LOGGER: ConsoleLogger = ConsoleLogger;

    /// Forward clipboard text from a browser `paste` event into the terminal.
    #[wasm_bindgen]
    pub fn rsko_paste_text(text: &str) {
        send_web_event(UserEvent::ClipboardPaste(text.to_string()));
    }

    #[wasm_bindgen(start)]
    pub fn start() {
        let _ = log::set_logger(&LOGGER);
        log::set_max_level(log::LevelFilter::Info);
        std::panic::set_hook(Box::new(|info| {
            web_sys::console::error_1(&JsValue::from_str(&format!("rsko panic: {info}")));
        }));
        let mut config = Config::parse_text(config::DEFAULT_CONFIG).unwrap_or_default();
        if let Ok(global) =
            js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("rskoConfigText"))
        {
            if let Some(text) = global.as_string().filter(|t| !t.trim().is_empty()) {
                match Config::parse_text(&text) {
                    Ok(parsed) => {
                        log::info!(
                            "loaded browser config (text_blink_fade={})",
                            parsed.ui.text_blink_fade
                        );
                        config = parsed;
                    }
                    Err(e) => {
                        web_sys::console::warn_1(&JsValue::from_str(&format!(
                            "rsko: browser config rejected, using defaults: {e}"
                        )));
                    }
                }
            }
        }
        let launch = LaunchOptions {
            cwd: None,
            command: Vec::new(),
        };
        if let Err(e) = run_gui(config, PathBuf::from("rsko.toml"), launch, None, None) {
            web_sys::console::error_1(&JsValue::from_str(&format!("rsko: {e:#}")));
        }
    }
}

pub(crate) fn run_gui(
    config: Config,
    config_path: PathBuf,
    launch: LaunchOptions,
    preloaded_font: Option<font::FontEngine>,
    imported_tab: Option<app::ImportedTab>,
) -> anyhow::Result<()> {
    // Validate the color configuration early for a friendly error.
    theme::Theme::from_config(&config.colors)?;
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .map_err(|e| anyhow::anyhow!("failed to create event loop: {e}"))?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    #[cfg(target_arch = "wasm32")]
    WEB_PROXY.with(|slot| {
        *slot.borrow_mut() = Some(proxy.clone());
    });
    let app = App::new(
        config,
        config_path,
        launch,
        proxy,
        preloaded_font,
        imported_tab,
    );
    #[cfg(target_arch = "wasm32")]
    {
        use winit::platform::web::EventLoopExtWebSys;
        event_loop.spawn_app(app);
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut app = app;
        event_loop
            .run_app(&mut app)
            .map_err(|e| anyhow::anyhow!("event loop error: {e}"))?;
        Ok(())
    }
}
