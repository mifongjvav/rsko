//! rsko-cli — helper commands for the rsko terminal.
//!
//! Outputs terminal escape sequences to stdout so it can be used directly in
//! interactive shells, scripts, or piped into an rsko session.
//!
//! SPDX-License-Identifier: MPL-2.0

mod ansi;
mod shader;
mod sixel;

use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Parser, Debug)]
#[command(
    name = "rsko-cli",
    version,
    about = "Utilities for the rsko terminal (Sixel images, GLSL shaders, ANSI test, nested WM)",
    long_about = "rsko-cli emits rsko terminal control sequences to stdout.\n\
Use it inside an rsko session to display images, place GLSL shaders, run the\n\
ANSI/SGR visual test, or toggle the nested Wayland compositor extension."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Display an image in the terminal using Sixel
    #[command(alias = "img", alias = "sixel")]
    Image(sixel::Args),
    /// Set, delete, or clear a terminal GLSL shader via DCS
    #[command(alias = "glsl")]
    Shader(shader::Args),
    /// Run the ANSI/SGR/truecolor/synchronized-output visual test
    #[command(name = "ansi-test")]
    AnsiTest(ansi::Args),
    /// Toggle the nested Wayland compositor extension (rsko-wm DCS)
    Wm(WmArgs),
}

#[derive(Args, Debug)]
struct WmArgs {
    #[arg(value_enum)]
    action: WmAction,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum WmAction {
    On,
    Off,
    Toggle,
}

impl WmAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
            Self::Toggle => "toggle",
        }
    }
}

fn write_stdout(bytes: &[u8]) -> anyhow::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(bytes)?;
    out.flush()?;
    Ok(())
}

fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Command::Image(args) => {
            let bytes = sixel::encode_args(&args)?;
            write_stdout(&bytes)
        }
        Command::Shader(args) => {
            let bytes = shader::encode_args(&args)?;
            write_stdout(&bytes)
        }
        Command::AnsiTest(args) => {
            let mut out = io::stdout().lock();
            ansi::write_test(&mut out, !args.no_animation)?;
            Ok(())
        }
        Command::Wm(args) => {
            let seq = format!("\x1bP+rsko-wm;{}\x1b\\", args.action.as_str());
            write_stdout(seq.as_bytes())
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if let Some(io_err) = e.downcast_ref::<io::Error>() {
                if io_err.kind() == io::ErrorKind::BrokenPipe {
                    return ExitCode::SUCCESS;
                }
            }
            eprintln!("rsko-cli: {e:#}");
            ExitCode::from(1)
        }
    }
}
