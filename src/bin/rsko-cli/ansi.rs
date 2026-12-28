//! ANSI/SGR/truecolor/synchronized-output visual test for rsko.
//!
//! Ported from the old `tools/ansi-test.sh` script.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::io::{self, Write};
use std::time::Duration;

use clap::Args as ClapArgs;

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// Skip sleeps and the 2-second synchronized-output animation
    #[arg(long)]
    pub no_animation: bool,
}

#[cfg(unix)]
mod signals {
    use std::sync::atomic::{AtomicBool, Ordering};

    static INTERRUPTED: AtomicBool = AtomicBool::new(false);

    extern "C" fn handler(_sig: libc::c_int) {
        INTERRUPTED.store(true, Ordering::Relaxed);
    }

    pub fn install() {
        INTERRUPTED.store(false, Ordering::Relaxed);
        unsafe {
            libc::signal(libc::SIGINT, handler as *const () as libc::sighandler_t);
            libc::signal(libc::SIGTERM, handler as *const () as libc::sighandler_t);
        }
    }

    pub fn interrupted() -> bool {
        INTERRUPTED.load(Ordering::Relaxed)
    }
}

#[cfg(not(unix))]
mod signals {
    pub fn install() {}
    pub fn interrupted() -> bool {
        false
    }
}

const CLEANUP: &str = "\x1b[?25h\x1b[?2026l\x1b[?1049l\x1b[0m";

fn sleep_if(animate: bool, ms: u64) {
    if animate && !signals::interrupted() {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

fn write_cleanup(out: &mut impl Write) {
    let _ = out.write_all(CLEANUP.as_bytes());
    let _ = out.flush();
}

/// Write the ANSI visual test to `out`. When `animate` is false, sleeps and
/// the frame loop are skipped (used by tests and quick demos).
pub fn write_test(out: &mut impl Write, animate: bool) -> io::Result<()> {
    signals::install();
    let result = write_body(out, animate);
    write_cleanup(out);
    result
}

fn write_body(out: &mut impl Write, animate: bool) -> io::Result<()> {
    writeln!(out, "== 16 colors (foreground) ==")?;
    for i in 0..8 {
        write!(out, "\x1b[3{i}m {i:>2} ")?;
    }
    writeln!(out)?;
    for i in 0..8 {
        write!(out, "\x1b[9{i}m {i:>2} ")?;
    }
    writeln!(out, "\n\n== 16 colors (background) ==")?;
    for i in 0..8 {
        write!(out, "\x1b[4{i}m {i:>2} ")?;
    }
    writeln!(out)?;
    for i in 0..8 {
        write!(out, "\x1b[10{i}m {i:>2} ")?;
    }
    writeln!(out)?;

    writeln!(out, "\n== 256 colors ==")?;
    for i in 16..=231 {
        write!(out, "\x1b[48;5;{i}m  ")?;
        if (i - 15) % 36 == 0 {
            writeln!(out, "\x1b[0m")?;
        }
    }
    for i in 232..=255 {
        write!(out, "\x1b[48;5;{i}m  ")?;
    }
    writeln!(out, "\x1b[0m")?;

    writeln!(out, "\n== 24-bit truecolor ==")?;
    for x in 0..=63 {
        let r = x * 255 / 63;
        let g = 255 - r;
        let b = (x * 4) % 256;
        write!(out, "\x1b[48;2;{r};{g};{b}m ")?;
    }
    writeln!(out, "\x1b[0m")?;
    write!(
        out,
        "\x1b[38;2;255;128;64mOrange truecolor foreground\x1b[0m  "
    )?;
    writeln!(
        out,
        "\x1b[48;2;30;120;200m\x1b[38;2;255;255;255m blue background + white text \x1b[0m"
    )?;
    write!(out, "\x1b[38:2::0:200:120mcolon form 38:2::r:g:b\x1b[0m  ")?;
    writeln!(out, "\x1b[38:2:255:80:180mcolon form 38:2:r:g:b\x1b[0m")?;

    writeln!(out, "\n== SGR attributes ==")?;
    writeln!(
        out,
        "\x1b[1mbold\x1b[0m \x1b[2mdim\x1b[0m \x1b[3mitalic\x1b[0m \x1b[7mreverse\x1b[0m \x1b[9mstrike\x1b[0m \x1b[53moverline\x1b[0m \x1b[8mhidden\x1b[0m"
    )?;
    writeln!(
        out,
        "underline: \x1b[4:1msingle\x1b[0m \x1b[4:2mdouble\x1b[0m \x1b[4:3mcurly\x1b[0m \x1b[4:4mdotted\x1b[0m \x1b[4:5mdashed\x1b[0m"
    )?;
    writeln!(
        out,
        "underline color: \x1b[4:1;58:2::255:60:60mred\x1b[0m \x1b[4:3;58:5:46mgreen\x1b[0m"
    )?;
    writeln!(
        out,
        "blink: \x1b[5;38;2;255;170;60mslow 1s\x1b[0m  \x1b[6;38;2;120;200;255mfast 0.5s\x1b[0m (set ui.text_blink_fade = true for smooth fade)"
    )?;
    writeln!(
        out,
        "script: x\x1b[73;38;2;255;170;60m2\x1b[0m, H\x1b[74;38;2;120;200;255m2\x1b[0mO (73 superscript / 74 subscript / 75 off)"
    )?;

    writeln!(out, "\n== synchronized output 2026 (2s animation) ==")?;
    sleep_if(animate, 300);
    if animate {
        write!(out, "\x1b[?1049h\x1b[?25l")?;
        out.flush()?;
        for frame in 0..60 {
            if signals::interrupted() {
                break;
            }
            write!(
                out,
                "\x1b[?2026h\x1b[HSynchronized output test (CSI ? 2026 h/l)  frame {frame:02} / 59\n"
            )?;
            writeln!(
                out,
                "Each frame is sent between 2026 h and 2026 l; it should update atomically.\n"
            )?;
            let pos = frame % 48;
            for c in 0..60 {
                if c >= pos && c < pos + 12 {
                    write!(out, "\x1b[48;2;255;150;50m \x1b[0m")?;
                } else {
                    write!(out, "\x1b[48;2;45;55;70m \x1b[0m")?;
                }
            }
            writeln!(
                out,
                "\n\nIf the bar/page flickers or tears, 2026 batching is not working."
            )?;
            write!(out, "\x1b[?2026l")?;
            out.flush()?;
            sleep_if(animate, 33);
        }
        write!(out, "\x1b[?25h\x1b[?1049l")?;
    } else {
        writeln!(
            out,
            "Synchronized output test (CSI ? 2026 h/l)  frame 00 / 59\nEach frame is sent between 2026 h and 2026 l; it should update atomically.\n"
        )?;
    }

    writeln!(out, "\n== 2026 timeout fallback (150ms) ==")?;
    write!(out, "\x1b[?2026h")?;
    out.flush()?;
    sleep_if(animate, 300);
    writeln!(
        out,
        "This line must appear although 2026 h is still active (timeout fallback)."
    )?;
    out.flush()?;
    sleep_if(animate, 300);
    write!(out, "\x1b[?2026l")?;
    writeln!(out, "\x1b[0m")?;
    writeln!(
        out,
        "\nDone. Run `clear` to remove blinking text from the screen."
    )?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_key_sections_without_sleeping() {
        let mut out = Vec::new();
        write_test(&mut out, false).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("== 16 colors (foreground) =="));
        assert!(s.contains("\x1b[38;2;255;128;64mOrange truecolor foreground"));
        assert!(s.contains("\x1b[4:3mcurly"));
        assert!(s.contains("\x1b[?2026h"));
        assert!(s.contains("\x1b[?2026l"));
        assert!(s.ends_with(CLEANUP));
    }
}
