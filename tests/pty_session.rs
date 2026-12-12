//! PTY integration tests: real processes, real PTY, no display needed.

use pibble::pty::{resolve_shell_in, Session, SessionEvent};
use std::path::Path;
use std::time::{Duration, Instant};

fn collect_until_exit(session: &Session, timeout: Duration) -> (Vec<u8>, Option<i32>) {
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match session.events.recv_timeout(remaining) {
            Ok(SessionEvent::Data(bytes)) => out.extend_from_slice(&bytes),
            Ok(SessionEvent::Exited(code)) => return (out, code),
            Err(_) => break,
        }
    }
    (out, None)
}

#[test]
fn shell_echo_and_exit() {
    if !Path::new("/bin/sh").exists() {
        eprintln!("skipping: /bin/sh unavailable");
        return;
    }
    let session = Session::spawn_with(
        Path::new("/bin/sh"),
        &["-c", "printf 'PTY:hello\n'"],
        80,
        24,
    )
    .expect("spawn sh");
    let (out, code) = collect_until_exit(&session, Duration::from_secs(10));
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("PTY:hello"), "output: {text:?}");
    assert_eq!(code, Some(0));
}

#[test]
fn resize_reaches_process() {
    if !Path::new("/bin/sh").exists() {
        return;
    }
    // stty size after resize: spawn a shell that reports size after a delay.
    let session = Session::spawn_with(
        Path::new("/bin/sh"),
        &["-c", "sleep 0.3; stty size"],
        80,
        24,
    )
    .unwrap();
    session.resize(91, 31);
    let (out, code) = collect_until_exit(&session, Duration::from_secs(10));
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("31 91"),
        "expected resized '31 91', got {text:?} code={code:?}"
    );
}

#[test]
fn terminate_kills_child() {
    if !Path::new("/bin/sh").exists() {
        return;
    }
    let mut session =
        Session::spawn_with(Path::new("/bin/sh"), &["-c", "sleep 30"], 80, 24).unwrap();
    session.terminate();
    let (_out, code) = collect_until_exit(&session, Duration::from_secs(10));
    assert!(code.is_some(), "child should be reaped after terminate()");
    assert_ne!(code, Some(0));
}

#[test]
fn shell_resolution() {
    let p = resolve_shell_in(None, Some("/bin/sh"), Some("/usr/bin:/bin"));
    assert_eq!(p, Path::new("/bin/sh"));
}

#[test]
fn write_reaches_process() {
    if !Path::new("/bin/sh").exists() {
        return;
    }
    let session = Session::spawn_with(
        Path::new("/bin/sh"),
        &["-c", "read x; printf 'GOT:%s\\n' \"$x\""],
        80,
        24,
    )
    .unwrap();
    assert!(session.write(b"hello-input\n"));
    let (out, code) = collect_until_exit(&session, Duration::from_secs(10));
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("GOT:hello-input"),
        "output: {text:?} code={code:?}"
    );
}
