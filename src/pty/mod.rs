//! PTY process lifecycle and threaded, non-blocking I/O.
//!
//! Threading model (the GTK main thread never blocks on the PTY):
//! - reader thread: PTY master → [`SessionEvent::Data`] over a channel
//! - writer thread: channel → PTY master (input queue; unbounded in Phase 1,
//!   backpressure is future work — see `docs/phase-1.md`)
//! - waiter thread: owns the child, reports [`SessionEvent::Exited`]
//!
//! A conventional PTY merges stdout/stderr into one byte stream; nothing here
//! claims to separate them.

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

#[derive(Debug)]
pub enum SessionEvent {
    Data(Vec<u8>),
    Exited(Option<i32>),
}

pub struct Session {
    input_tx: Option<mpsc::Sender<Vec<u8>>>,
    killer: Arc<Mutex<Option<Box<dyn ChildKiller + Send>>>>,
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    exited: Arc<AtomicBool>,
    pub events: mpsc::Receiver<SessionEvent>,
}

/// Resolve a shell executable: explicit config value, else `$SHELL`, else
/// `bash`, else `sh` — searched on `path_var` when given as a bare name.
pub fn resolve_shell_in(
    explicit: Option<&str>,
    shell_env: Option<&str>,
    path_var: Option<&str>,
) -> PathBuf {
    if let Some(s) = explicit.filter(|s| !s.is_empty()) {
        return find_on_path(s, path_var);
    }
    if let Some(s) = shell_env.filter(|s| !s.is_empty()) {
        let p = Path::new(s);
        if p.exists() {
            return p.to_path_buf();
        }
    }
    for candidate in ["bash", "sh"] {
        let p = find_on_path(candidate, path_var);
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("sh")
}

fn find_on_path(name: &str, path_var: Option<&str>) -> PathBuf {
    let p = Path::new(name);
    if p.components().count() > 1 || p.is_absolute() {
        return p.to_path_buf();
    }
    if let Some(var) = path_var {
        for dir in var.split(':') {
            if dir.is_empty() {
                continue;
            }
            let candidate = Path::new(dir).join(name);
            if candidate.exists() {
                return candidate;
            }
        }
    }
    p.to_path_buf()
}

pub fn resolve_shell(explicit: Option<&str>) -> PathBuf {
    resolve_shell_in(
        explicit,
        std::env::var("SHELL").ok().as_deref(),
        std::env::var("PATH").ok().as_deref(),
    )
}

impl Session {
    /// Spawn `program` (with `args`) attached to a fresh PTY.
    pub fn spawn_with(
        program: &Path,
        args: &[&str],
        cols: u16,
        rows: u16,
    ) -> std::io::Result<Self> {
        let system = native_pty_system();
        let pair = system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        let mut command = CommandBuilder::new(program);
        for arg in args {
            command.arg(arg);
        }
        command.env("TERM", "xterm-256color");
        // Like other terminals launched from a shell, start in the current
        // directory (portable-pty would otherwise default to $HOME).
        if let Ok(cwd) = std::env::current_dir() {
            command.cwd(cwd);
        }

        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        drop(pair.slave);

        let killer: Arc<Mutex<Option<Box<dyn ChildKiller + Send>>>> =
            Arc::new(Mutex::new(Some(child.clone_killer())));
        let master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>> =
            Arc::new(Mutex::new(Some(pair.master)));
        let exited = Arc::new(AtomicBool::new(false));

        let (event_tx, event_rx) = mpsc::channel::<SessionEvent>();
        let (input_tx, input_rx) = mpsc::channel::<Vec<u8>>();

        // Writer thread.
        {
            let master_clone = Arc::clone(&master);
            std::thread::spawn(move || {
                let writer = {
                    let guard = master_clone.lock().unwrap();
                    match guard.as_ref() {
                        Some(m) => m.take_writer(),
                        None => return,
                    }
                };
                let writer = match writer {
                    Ok(w) => w,
                    Err(_) => return,
                };
                let mut writer = writer;
                for bytes in input_rx {
                    if writer.write_all(&bytes).is_err() {
                        break;
                    }
                    let _ = writer.flush();
                }
            });
        }

        // Reader thread.
        {
            let master_clone = Arc::clone(&master);
            let tx = event_tx.clone();
            std::thread::spawn(move || {
                let reader = {
                    let guard = master_clone.lock().unwrap();
                    match guard.as_ref() {
                        Some(m) => m.try_clone_reader(),
                        None => return,
                    }
                };
                let mut reader = match reader {
                    Ok(r) => r,
                    Err(_) => return,
                };
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if tx.send(SessionEvent::Data(buf[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                        // Linux reports EIO (5) when the slave side closes.
                        Err(e) if e.raw_os_error() == Some(5) => break,
                        Err(_) => break,
                    }
                }
            });
        }

        // Waiter thread: owns the child handle.
        {
            let tx = event_tx.clone();
            let exited_clone = Arc::clone(&exited);
            std::thread::spawn(move || {
                let result = child.wait();
                exited_clone.store(true, Ordering::SeqCst);
                let code = result.ok().map(|s| s.exit_code() as i32);
                let _ = tx.send(SessionEvent::Exited(code));
            });
        }
        drop(event_tx);

        Ok(Self {
            input_tx: Some(input_tx),
            killer,
            master,
            exited,
            events: event_rx,
        })
    }

    /// Spawn an interactive shell (no args; a shell whose stdin is a TTY
    /// starts interactively).
    pub fn spawn_shell(shell: Option<&str>, cols: u16, rows: u16) -> std::io::Result<Self> {
        let program = resolve_shell(shell);
        Self::spawn_with(&program, &[], cols, rows)
    }

    /// Queue bytes for the PTY. Non-blocking; returns false if the writer
    /// thread is gone (child exited / session terminated).
    pub fn write(&self, bytes: &[u8]) -> bool {
        match &self.input_tx {
            Some(tx) => tx.send(bytes.to_vec()).is_ok(),
            None => false,
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        if let Ok(guard) = self.master.lock() {
            if let Some(m) = guard.as_ref() {
                let _ = m.resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                });
            }
        }
    }

    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    /// Terminate the child. Idempotent. Note: this kills the direct child
    /// only; grandchildren in other process groups are a documented Phase 1
    /// limitation.
    pub fn terminate(&mut self) {
        self.input_tx.take();
        if self.exited.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(mut guard) = self.killer.lock() {
            if let Some(mut k) = guard.take() {
                let _ = k.kill();
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_prefers_explicit_then_env_then_path() {
        let p = resolve_shell_in(Some("/bin/bash"), Some("/bin/sh"), Some("/usr/bin:/bin"));
        assert_eq!(p, PathBuf::from("/bin/bash"));
        let p = resolve_shell_in(None, Some("/bin/sh"), Some("/usr/bin"));
        assert_eq!(p, PathBuf::from("/bin/sh"));
        let p = resolve_shell_in(None, Some("/nonexistent/sh"), Some("/bin"));
        assert!(
            p.as_path() == Path::new("/bin/bash")
                || p.as_path() == Path::new("/bin/sh")
                || p.as_path() == Path::new("sh"),
            "{p:?}"
        );
    }

    #[test]
    fn resolve_bare_name_searches_path() {
        let p = resolve_shell_in(Some("sh"), None, Some("/bin:/usr/bin"));
        assert!(p.ends_with("sh") && p.is_absolute(), "{p:?}");
    }
}
