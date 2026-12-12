//! PTY process lifecycle and threaded, non-blocking I/O.
//!
//! Threading model (the GTK main thread never blocks on the PTY):
//! - reader thread: PTY master → bounded [`SessionEvent`] channel
//! - writer thread: bounded input channel → PTY master
//! - waiter thread: owns the child, reports [`SessionEvent::Exited`]
//!
//! Backpressure (Phase 1.1): both channels are *bounded*.
//! - Output: when the event channel is full the reader thread blocks,
//!   stops draining the PTY, the kernel PTY buffer fills, and the child
//!   blocks on write. This is deliberate terminal backpressure — output is
//!   never silently dropped, and memory stays bounded by the channel cap
//!   plus the kernel buffer. The consumer (GTK poll) drains every 8 ms.
//! - Input: [`Session::write`] never blocks the caller. If the input queue
//!   is full (child stopped/not reading, e.g. after Ctrl+S or a stopped
//!   job), the bytes are dropped, counted in
//!   [`Session::dropped_input_bytes`], and `false` is returned. Human-paced
//!   keyboard input cannot fill the queue in practice; paste of very large
//!   text into a stopped program is the realistic drop case.
//!
//! Shutdown: [`Session::terminate`] signals the whole descendant tree
//! (discovered via `/proc`) plus the child's process group with SIGTERM,
//! then escalates to SIGKILL after a grace period if the child has not
//! exited. Interactive shells ignore SIGTERM, so SIGHUP is sent first —
//! hangup is the traditional terminal-close signal and interactive shells
//! exit on it (re-HUPping their jobs when `huponexit` applies).
//!
//! A conventional PTY merges stdout/stderr into one byte stream; nothing
//! here claims to separate them.

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// Bounded output-event queue (chunks of up to 8 KiB each).
pub const EVENT_CHANNEL_CAP: usize = 256;
/// Bounded input queue (messages; keyboard input is one message per key).
pub const INPUT_CHANNEL_CAP: usize = 64;
/// Grace period between SIGTERM/SIGHUP and SIGKILL escalation on terminate().
pub const TERMINATE_GRACE: Duration = Duration::from_millis(300);

#[derive(Debug)]
pub enum SessionEvent {
    Data(Vec<u8>),
    Exited(Option<i32>),
}

pub struct Session {
    input_tx: Option<mpsc::SyncSender<Vec<u8>>>,
    killer: Arc<Mutex<Option<Box<dyn ChildKiller + Send>>>>,
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    exited: Arc<AtomicBool>,
    dropped_input_bytes: Arc<AtomicUsize>,
    child_pid: Option<u32>,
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

/// Parse the ppid field out of a `/proc/<pid>/stat` line. The comm field is
/// parenthesised and may contain spaces or parentheses, so fields are taken
/// relative to the last `)`.
fn parse_ppid(stat: &str) -> Option<u32> {
    let after_comm = stat.rsplit(')').next()?;
    // Fields after comm: state ppid pgrp ...
    let mut fields = after_comm.split_whitespace();
    let _state = fields.next()?;
    fields.next()?.parse().ok()
}

/// All descendants of `root` (root first, then breadth-first descendants),
/// discovered by scanning `/proc`. Best-effort: processes that exit during
/// the scan are simply absent from the result.
pub fn collect_descendants(root: u32) -> Vec<u32> {
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if pid == root {
                continue;
            }
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            if let Some(ppid) = parse_ppid(&stat) {
                children.entry(ppid).or_default().push(pid);
            }
        }
    }
    let mut out = vec![root];
    let mut queue = std::collections::VecDeque::from([root]);
    while let Some(parent) = queue.pop_front() {
        if let Some(kids) = children.get(&parent) {
            for kid in kids {
                out.push(*kid);
                queue.push_back(*kid);
            }
        }
    }
    out
}

fn signal_pid(pid: u32, sig: libc::c_int) {
    // SAFETY: kill() with a pid we just discovered in /proc; ESRCH (already
    // exited) and EPERM are ignored by design (best-effort teardown).
    unsafe {
        libc::kill(pid as libc::pid_t, sig);
    }
}

fn signal_group(pid: u32, sig: libc::c_int) {
    // The PTY child is a session leader, so its pgid equals its pid; a
    // negative pid targets the whole group. Fails harmlessly (ESRCH) when
    // the child is not a group leader.
    unsafe {
        libc::kill(-(pid as libc::pid_t), sig);
    }
}

/// Signal every pid in `tree` (deepest first) plus the root's process group.
fn signal_tree(tree: &[u32], sig: libc::c_int) {
    for pid in tree.iter().rev() {
        signal_pid(*pid, sig);
    }
    if let Some(root) = tree.first() {
        signal_group(*root, sig);
    }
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

        let child_pid = child.process_id();
        let killer: Arc<Mutex<Option<Box<dyn ChildKiller + Send>>>> =
            Arc::new(Mutex::new(Some(child.clone_killer())));
        #[cfg(unix)]
        let master_fd = pair.master.as_raw_fd();
        #[cfg(not(unix))]
        let master_fd: Option<std::os::unix::io::RawFd> = None;
        let master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>> =
            Arc::new(Mutex::new(Some(pair.master)));
        let exited = Arc::new(AtomicBool::new(false));
        let dropped_input_bytes = Arc::new(AtomicUsize::new(0));

        let (event_tx, event_rx) = mpsc::sync_channel::<SessionEvent>(EVENT_CHANNEL_CAP);
        let (input_tx, input_rx) = mpsc::sync_channel::<Vec<u8>>(INPUT_CHANNEL_CAP);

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

        // Exit code shared waiter -> reader. The reader is the ONLY sender
        // on the event channel and emits Exited last, after draining all
        // buffered output. (Two senders racing could let Exited overtake
        // Data chunks still queued in a blocked reader — tail loss under
        // load, found by the rapid-output test in Phase 1.1.)
        let exit_code: Arc<Mutex<Option<Option<i32>>>> = Arc::new(Mutex::new(None));

        // Reader thread. `send` on a sync_channel blocks when full — that
        // block IS the backpressure mechanism (see module docs).
        {
            let master_clone = Arc::clone(&master);
            let tx = event_tx.clone();
            let exit_code = Arc::clone(&exit_code);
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
                let mut readable_streak_after_exit = 0u32;
                'outer: loop {
                    // Poll with a short timeout so child exit is noticed
                    // even if a grandchild holds the slave open (no EOF).
                    #[cfg(unix)]
                    let ready = match master_fd {
                        Some(fd) => {
                            let mut pfd = libc::pollfd {
                                fd,
                                events: libc::POLLIN,
                                revents: 0,
                            };
                            // SAFETY: fd borrowed from the master handle,
                            // which outlives this thread (held in Session).
                            let ret = unsafe { libc::poll(&mut pfd, 1, 20) };
                            if ret > 0 {
                                pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0
                            } else {
                                false
                            }
                        }
                        None => true,
                    };
                    #[cfg(not(unix))]
                    let ready = true;
                    let child_exited = exit_code.lock().unwrap().is_some();
                    if ready {
                        match reader.read(&mut buf) {
                            Ok(0) => break 'outer,
                            Ok(n) => {
                                if tx.send(SessionEvent::Data(buf[..n].to_vec())).is_err() {
                                    break 'outer;
                                }
                                if child_exited {
                                    readable_streak_after_exit += 1;
                                    // Grandchild flooding after child exit:
                                    // drain briefly, then deliver Exited.
                                    if readable_streak_after_exit > 25 {
                                        break 'outer;
                                    }
                                } else {
                                    readable_streak_after_exit = 0;
                                }
                                continue 'outer;
                            }
                            Err(e) if e.raw_os_error() == Some(5) => break 'outer, // EIO: slave closed
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                                continue 'outer
                            }
                            Err(_) => break 'outer,
                        }
                    }
                    // No data within the poll window.
                    if child_exited {
                        // Final drain attempt: data may still be buffered
                        // in the kernel even though the child is gone.
                        #[cfg(unix)]
                        if let Some(fd) = master_fd {
                            let mut pfd = libc::pollfd {
                                fd,
                                events: libc::POLLIN,
                                revents: 0,
                            };
                            let ret = unsafe { libc::poll(&mut pfd, 1, 0) };
                            if ret > 0 && pfd.revents & libc::POLLIN != 0 {
                                continue 'outer;
                            }
                        }
                        break 'outer;
                    }
                }
                // EOF (or child exit with slave held open): wait briefly
                // for the waiter to record the code, then emit Exited LAST.
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                let code = loop {
                    if let Some(code) = *exit_code.lock().unwrap() {
                        break code;
                    }
                    if std::time::Instant::now() >= deadline {
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                };
                let _ = tx.send(SessionEvent::Exited(code));
            });
        }

        // Waiter thread: owns the child handle, records its exit code for
        // the reader (sole channel sender). Does not send directly.
        {
            let exit_code_clone = Arc::clone(&exit_code);
            let exited_clone = Arc::clone(&exited);
            std::thread::spawn(move || {
                let result = child.wait();
                exited_clone.store(true, Ordering::SeqCst);
                let code = result.ok().map(|s| s.exit_code() as i32);
                *exit_code_clone.lock().unwrap() = Some(code);
            });
        }
        drop(event_tx);

        Ok(Self {
            input_tx: Some(input_tx),
            killer,
            master,
            exited,
            dropped_input_bytes,
            child_pid,
            events: event_rx,
        })
    }

    /// Spawn an interactive shell (no args; a shell whose stdin is a TTY
    /// starts interactively).
    pub fn spawn_shell(shell: Option<&str>, cols: u16, rows: u16) -> std::io::Result<Self> {
        let program = resolve_shell(shell);
        Self::spawn_with(&program, &[], cols, rows)
    }

    /// PID of the direct child, if the platform reported one.
    pub fn child_pid(&self) -> Option<u32> {
        self.child_pid
    }

    /// Bytes dropped by [`Session::write`] because the bounded input queue
    /// was full (see module docs).
    pub fn dropped_input_bytes(&self) -> usize {
        self.dropped_input_bytes.load(Ordering::Relaxed)
    }

    /// Queue bytes for the PTY without ever blocking the caller. Returns
    /// false when the writer thread is gone, or when the bounded queue is
    /// full (bytes dropped and counted).
    pub fn write(&self, bytes: &[u8]) -> bool {
        let Some(tx) = &self.input_tx else {
            return false;
        };
        match tx.try_send(bytes.to_vec()) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(_)) => {
                self.dropped_input_bytes
                    .fetch_add(bytes.len(), Ordering::Relaxed);
                false
            }
            Err(mpsc::TrySendError::Disconnected(_)) => false,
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

    /// Terminate the child *tree*: HUP+TERM to all descendants and the
    /// process group now, SIGKILL escalation after [`TERMINATE_GRACE`] if
    /// the child is still alive. Idempotent and non-blocking (escalation
    /// runs on its own thread), so it is safe to call from the GTK thread
    /// during window close.
    pub fn terminate(&mut self) {
        self.input_tx.take();
        if self.exited.load(Ordering::SeqCst) {
            return;
        }
        match self.child_pid {
            Some(pid) => {
                let tree = collect_descendants(pid);
                signal_tree(&tree, libc::SIGHUP);
                signal_tree(&tree, libc::SIGTERM);
                let killer = Arc::clone(&self.killer);
                let exited = Arc::clone(&self.exited);
                std::thread::spawn(move || {
                    std::thread::sleep(TERMINATE_GRACE);
                    if exited.load(Ordering::SeqCst) {
                        return;
                    }
                    // Re-discover: descendants may have forked meanwhile.
                    let tree = collect_descendants(pid);
                    signal_tree(&tree, libc::SIGKILL);
                    if let Ok(mut guard) = killer.lock() {
                        if let Some(mut k) = guard.take() {
                            let _ = k.kill();
                        }
                    }
                });
            }
            None => {
                if let Ok(mut guard) = self.killer.lock() {
                    if let Some(mut k) = guard.take() {
                        let _ = k.kill();
                    }
                }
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

    #[test]
    fn parse_ppid_handles_comm_with_spaces() {
        // pid (comm with spaces) state ppid ...
        assert_eq!(parse_ppid("42 (my shell) S 7 42 42 0"), Some(7));
        assert_eq!(parse_ppid("42 (bash) R 1 42"), Some(1));
        assert_eq!(parse_ppid("garbage"), None);
    }

    #[test]
    fn descendants_include_children() {
        // Our own process is a valid root whose descendants may be empty,
        // but the root itself must always be present.
        let tree = collect_descendants(std::process::id());
        assert_eq!(tree.first(), Some(&std::process::id()));
    }
}
