//! Send custom GLSL shader commands to rsko using its DCS protocol.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::io::{self, Read};
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use clap::Args as ClapArgs;

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// GLSL source file (use '-' or omit to read from stdin)
    #[arg(value_name = "FILE")]
    pub shader: Option<PathBuf>,

    /// Shader rectangle id (0 lets rsko choose)
    #[arg(long, default_value_t = 0)]
    pub id: u32,

    /// Rectangle width in terminal cells
    #[arg(long, default_value_t = 40)]
    pub cols: u32,

    /// Rectangle height in terminal cells
    #[arg(long, default_value_t = 15)]
    pub rows: u32,

    /// Shader mode: auto, full, or shadertoy
    #[arg(long, default_value = "auto", value_parser = ["auto", "full", "shadertoy"])]
    pub mode: String,

    /// Delete the shader with this id
    #[arg(long, value_name = "ID", conflicts_with = "clear")]
    pub delete: Option<u32>,

    /// Remove all shaders
    #[arg(long)]
    pub clear: bool,
}

fn dcs(payload: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 8);
    out.extend_from_slice(b"\x1bP+s");
    out.extend_from_slice(payload.as_bytes());
    out.extend_from_slice(b"\x1b\\");
    out
}

fn read_source(path: Option<&PathBuf>) -> Result<String> {
    match path {
        Some(p) if p.as_os_str() != "-" => {
            std::fs::read_to_string(p).with_context(|| format!("failed to read {}", p.display()))
        }
        _ => {
            let mut src = String::new();
            io::stdin()
                .read_to_string(&mut src)
                .context("failed to read shader source from stdin")?;
            Ok(src)
        }
    }
}

pub fn encode_args(args: &Args) -> Result<Vec<u8>> {
    if args.clear {
        return Ok(dcs("cmd=clear\n"));
    }
    if let Some(id) = args.delete {
        return Ok(dcs(&format!("cmd=delete id={id}\n")));
    }
    if args.cols == 0 || args.rows == 0 {
        bail!("--cols and --rows must be greater than zero");
    }
    let src = read_source(args.shader.as_ref())?;
    if src.is_empty() {
        bail!("shader source is empty");
    }
    let mut header = format!(
        "cmd=set id={} cols={} rows={}",
        args.id, args.cols, args.rows
    );
    if args.mode != "auto" {
        header.push_str(" mode=");
        header.push_str(&args.mode);
    }
    let mut payload = String::with_capacity(header.len() + 1 + src.len());
    payload.push_str(&header);
    payload.push('\n');
    payload.push_str(&src);
    Ok(dcs(&payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_and_delete_dcs() {
        let clear = Args {
            shader: None,
            id: 0,
            cols: 40,
            rows: 15,
            mode: "auto".into(),
            delete: None,
            clear: true,
        };
        assert_eq!(encode_args(&clear).unwrap(), b"\x1bP+scmd=clear\n\x1b\\");

        let delete = Args {
            clear: false,
            delete: Some(7),
            ..clear
        };
        assert_eq!(
            encode_args(&delete).unwrap(),
            b"\x1bP+scmd=delete id=7\n\x1b\\"
        );
    }
}
