//! Terminal input modes the TUI turns on: raw mode, bracketed paste and
//! extended keyboard reporting. They are entered at startup, left at exit,
//! and left and re-entered around an external editor.
//!
//! Keyboard reporting follows openai/codex at
//! f8cc658d4616a071489aa0d2d67a04b57cb20412
//! (`codex-rs/tui/src/terminal_capabilities/keyboard_modes.rs`): push the
//! kitty flags without asking first, because terminals without the protocol
//! ignore them. A support query would read type-ahead and wait up to two
//! seconds on a terminal that never answers.

use std::io::{self, Write};
use std::time::Duration;

use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::queue;

/// Set to `1` to keep legacy key encoding, for terminals or keyboard
/// layouts where the kitty protocol misreports keys.
pub const DISABLE_KEYBOARD_ENV: &str = "MOTE_DISABLE_KEYBOARD_ENHANCEMENT";

/// Longest wait for tmux to report its key format at startup.
const TMUX_PROBE_TIMEOUT: Duration = Duration::from_millis(250);

/// The extended key reporting requested from this terminal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyboardProtocol {
    /// Kitty progressive enhancement: `CSI > 5 u`.
    kitty: bool,
    /// xterm `modifyOtherKeys` 2. Only tmux configured for CSI-u gets it:
    /// crossterm cannot parse the default `CSI 27 ; modifier ; key ~` form,
    /// so asking for it elsewhere would lose Ctrl chords.
    modify_other_keys: bool,
}

impl KeyboardProtocol {
    pub const LEGACY: KeyboardProtocol = KeyboardProtocol {
        kitty: false,
        modify_other_keys: false,
    };
    pub const KITTY: KeyboardProtocol = KeyboardProtocol {
        kitty: true,
        modify_other_keys: false,
    };

    pub fn from_env() -> KeyboardProtocol {
        let disabled = std::env::var(DISABLE_KEYBOARD_ENV).is_ok_and(|value| value == "1");
        let term = std::env::var("TERM").unwrap_or_default();
        let in_tmux = std::env::var_os("TMUX").is_some();
        KeyboardProtocol::resolve(disabled, &term, in_tmux, &tmux_key_format)
    }

    fn resolve(
        disabled: bool,
        term: &str,
        in_tmux: bool,
        tmux_key_format: &dyn Fn() -> Option<String>,
    ) -> KeyboardProtocol {
        if disabled || matches!(term, "dumb" | "linux") {
            return KeyboardProtocol::LEGACY;
        }
        KeyboardProtocol {
            kitty: true,
            modify_other_keys: in_tmux && tmux_key_format().as_deref() == Some("csi-u"),
        }
    }

    /// Request the protocol on the current screen.
    pub(crate) fn push(self, writer: &mut impl Write) -> io::Result<()> {
        if self.kitty {
            queue!(
                writer,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            )?;
        }
        if self.modify_other_keys {
            writer.write_all(b"\x1b[>4;2m")?;
        }
        Ok(())
    }

    /// Undo one [`KeyboardProtocol::push`] on the current screen.
    pub(crate) fn pop(self, writer: &mut impl Write) -> io::Result<()> {
        if self.modify_other_keys {
            writer.write_all(b"\x1b[>4;0m")?;
        }
        if self.kitty {
            queue!(writer, PopKeyboardEnhancementFlags)?;
        }
        Ok(())
    }
}

/// tmux's `extended-keys-format`, or `None` when tmux is too old to have the
/// option or does not answer in time.
fn tmux_key_format() -> Option<String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let output = std::process::Command::new("tmux")
            .args(["show-options", "-sqv", "extended-keys-format"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let _ = sender.send(output);
    });
    let output = receiver.recv_timeout(TMUX_PROBE_TIMEOUT).ok()?.ok()?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The parts of the terminal that are not escape sequences. Tests record
/// these calls instead of touching a TTY.
pub trait TerminalDevice: Send {
    fn enter_raw(&mut self) -> io::Result<()>;
    fn leave_raw(&mut self) -> io::Result<()>;
    fn size(&self) -> io::Result<(u16, u16)>;
}

/// The controlling terminal, through crossterm.
#[derive(Default)]
pub struct RealTerminal {
    /// Line settings the parent shell gave us, so an editor that dies
    /// without cleaning up cannot change what Mote restores at exit.
    #[cfg(unix)]
    cooked: Option<libc::termios>,
}

impl TerminalDevice for RealTerminal {
    fn enter_raw(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        if let Some(cooked) = self.cooked.take() {
            // Also drop unread input: an editor's terminal queries can be
            // answered after it exits and would be typed into the draft.
            // SAFETY: `cooked` was filled by `tcgetattr` on the same fd.
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &cooked);
                libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
            }
        }
        crossterm::terminal::enable_raw_mode()
    }

    fn leave_raw(&mut self) -> io::Result<()> {
        crossterm::terminal::disable_raw_mode()?;
        #[cfg(unix)]
        {
            let mut cooked = std::mem::MaybeUninit::uninit();
            // SAFETY: `cooked` is only read after `tcgetattr` reports success.
            self.cooked = unsafe {
                (libc::tcgetattr(libc::STDIN_FILENO, cooked.as_mut_ptr()) == 0)
                    .then(|| cooked.assume_init())
            };
        }
        Ok(())
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        crossterm::terminal::size()
    }
}

/// Every input mode, entered and left as one ordered unit.
pub struct TerminalModes {
    device: Box<dyn TerminalDevice>,
    pub(crate) keyboard: KeyboardProtocol,
}

impl TerminalModes {
    pub fn new(device: Box<dyn TerminalDevice>, keyboard: KeyboardProtocol) -> TerminalModes {
        TerminalModes { device, keyboard }
    }

    pub(crate) fn enter(&mut self, writer: &mut impl Write) -> io::Result<()> {
        self.device.enter_raw()?;
        queue!(writer, EnableBracketedPaste)?;
        self.keyboard.push(writer)?;
        writer.flush()
    }

    /// The reverse of [`TerminalModes::enter`]. Raw mode goes last, and is
    /// left even when a write fails.
    pub(crate) fn leave(&mut self, writer: &mut impl Write) -> io::Result<()> {
        let written = self
            .keyboard
            .pop(writer)
            .and_then(|()| queue!(writer, DisableBracketedPaste))
            .and_then(|()| writer.flush());
        self.device.leave_raw().and(written)
    }

    pub(crate) fn size(&self) -> Option<(u16, u16)> {
        self.device.size().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(run: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> String {
        let mut out = Vec::new();
        run(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn protocol_follows_the_terminal() {
        let csi_u = &|| Some("csi-u".to_string());
        let xterm = &|| Some("xterm".to_string());
        let resolve = KeyboardProtocol::resolve;
        assert_eq!(
            resolve(false, "xterm-256color", false, csi_u),
            KeyboardProtocol::KITTY
        );
        assert!(resolve(false, "tmux-256color", true, csi_u).modify_other_keys);
        // crossterm cannot parse tmux's xterm format, so never request it.
        assert!(!resolve(false, "tmux-256color", true, xterm).modify_other_keys);
        assert!(!resolve(false, "tmux-256color", true, &|| None).modify_other_keys);
        for (disabled, term) in [(true, "xterm"), (false, "dumb"), (false, "linux")] {
            assert_eq!(
                resolve(disabled, term, true, csi_u),
                KeyboardProtocol::LEGACY
            );
        }
    }

    #[test]
    fn push_and_pop_are_balanced() {
        let kitty = KeyboardProtocol::KITTY;
        assert_eq!(bytes(|out| kitty.push(out)), "\x1b[>5u");
        assert_eq!(bytes(|out| kitty.pop(out)), "\x1b[<1u");
        let both = KeyboardProtocol {
            kitty: true,
            modify_other_keys: true,
        };
        assert_eq!(bytes(|out| both.push(out)), "\x1b[>5u\x1b[>4;2m");
        assert_eq!(bytes(|out| both.pop(out)), "\x1b[>4;0m\x1b[<1u");
        let legacy = KeyboardProtocol::LEGACY;
        assert_eq!(bytes(|out| legacy.push(out)), "");
        assert_eq!(bytes(|out| legacy.pop(out)), "");
    }
}
