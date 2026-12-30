//! Copying text to the clipboard of the terminal the user sits at, which may be at the other
//! end of an ssh connection: by OSC 52, the terminal's own clipboard sequence.
//!
//! Inside tmux a program's OSC 52 reaches the terminal only with `set-clipboard on`; with
//! `external` (tmux's default) tmux drops it. So there the text goes to `tmux load-buffer -w`,
//! which keeps it as a paste buffer and sends it on to the terminal whatever `set-clipboard`
//! says. Only if that fails (tmux older than 3.2 has no `-w`) is OSC 52 written: plain, for
//! `set-clipboard on`, and wrapped for tmux's passthrough, for `allow-passthrough on`.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

/// How the text went out, for the status line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// Through `tmux load-buffer -w`.
    Tmux,
    /// OSC 52 written to the terminal.
    Osc52,
}

pub fn copy(text: &str) -> Result<Route> {
    let in_tmux = std::env::var_os("TMUX").is_some_and(|t| !t.is_empty());
    if in_tmux && tmux_load_buffer(text).is_ok() {
        return Ok(Route::Tmux);
    }
    let mut out = osc52(text);
    if in_tmux {
        out += &passthrough(&out);
    }
    let mut stdout = std::io::stdout();
    stdout.write_all(out.as_bytes()).and_then(|()| stdout.flush()).context("writing OSC 52")?;
    Ok(Route::Osc52)
}

fn tmux_load_buffer(text: &str) -> Result<()> {
    let mut child = Command::new("tmux")
        .args(["load-buffer", "-w", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child.stdin.take().expect("stdin is piped").write_all(text.as_bytes())?;
    if !child.wait()?.success() {
        bail!("tmux load-buffer failed");
    }
    Ok(())
}

/// The OSC 52 sequence that sets the clipboard (`c`) to `text`.
fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", base64(text.as_bytes()))
}

/// `seq` wrapped in tmux's DCS passthrough: every ESC inside doubled.
fn passthrough(seq: &str) -> String {
    format!("\x1bPtmux;{}\x1b\\", seq.replace('\x1b', "\x1b\x1b"))
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_as_rfc_4648_says() {
        // RFC 4648, section 10 (test vectors).
        for (plain, coded) in
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")]
        {
            assert_eq!(base64(plain.as_bytes()), coded, "{plain:?}");
        }
        assert_eq!(base64("é\n".as_bytes()), "w6kK");
    }

    #[test]
    fn sequences() {
        assert_eq!(osc52("hi"), "\x1b]52;c;aGk=\x07");
        assert_eq!(passthrough(&osc52("hi")), "\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\");
    }
}
