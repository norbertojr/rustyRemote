//! SSH terminal input: wraps the ssh.exe PTY and types the saved password once, at the login prompt.
use egui_xterm::pty::PtyBackend;
use egui_xterm::{TerminalInput, TerminalIoError, TerminalSize};
use std::time::{Duration, Instant};

/// Only the login phase may receive the password; later prompts belong to the remote shell.
const LOGIN_WINDOW: Duration = Duration::from_secs(20);

pub struct SshInput {
    pty: PtyBackend,
    /// Taken on first use, so a rejected password is never retried automatically.
    password: Option<String>,
    started: Instant,
    /// Last bytes of output, enough to see a prompt split across reads.
    tail: Vec<u8>,
}

impl SshInput {
    pub fn new(pty: PtyBackend, password: Option<String>) -> Self {
        Self {
            pty,
            password: password.filter(|p| !p.is_empty()),
            started: Instant::now(),
            tail: Vec::new(),
        }
    }
}

/// OpenSSH login prompts: "user@host's password:" (password auth) or "(user@host) Password:"
/// (keyboard-interactive). A sudo prompt is never answered.
pub fn is_password_prompt(tail: &str) -> bool {
    let line = tail
        .trim_end()
        .rsplit(['\n', '\r'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    line.ends_with("password:") && !line.contains("[sudo]")
}

impl TerminalInput for SshInput {
    fn poll_read(&mut self, buf: &mut [u8]) -> Result<usize, TerminalIoError> {
        let n = self.pty.poll_read(buf)?;
        if n > 0 && self.password.is_some() {
            if self.started.elapsed() > LOGIN_WINDOW {
                self.password = None;
            } else {
                self.tail.extend_from_slice(&buf[..n]);
                let keep = self.tail.len().saturating_sub(256);
                self.tail.drain(..keep);
                if is_password_prompt(&String::from_utf8_lossy(&self.tail)) {
                    let pw = self.password.take().unwrap_or_default();
                    self.pty.write_bytes(pw.as_bytes())?;
                    self.pty.write_bytes(b"\r")?;
                }
            }
        }
        Ok(n)
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), TerminalIoError> {
        self.pty.write_bytes(bytes)
    }

    fn resize(&mut self, size: TerminalSize) -> Result<(), TerminalIoError> {
        self.pty.resize(size)
    }

    fn is_closed(&self) -> bool {
        self.pty.is_closed()
    }
}

#[cfg(test)]
mod tests {
    use super::is_password_prompt;

    #[test]
    fn answers_only_login_prompts() {
        assert!(is_password_prompt("user@10.0.0.9's password: "));
        assert!(is_password_prompt("banner\r\n(root@srv) Password: "));
        assert!(!is_password_prompt("[sudo] password for user: "));
        assert!(!is_password_prompt("password: ok\r\nroot@srv:~# "));
        assert!(!is_password_prompt("Last login: Mon\r\n"));
    }
}
