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
fn closing_pty_descriptors_does_not_report_early_exit() {
    if !Path::new("/bin/sh").exists() {
        return;
    }
    let session = Session::spawn_with(
        Path::new("/bin/sh"),
        &["-c", "exec 0<&- 1>&- 2>&-; sleep 2.5; exit 7"],
        80,
        24,
    )
    .unwrap();
    let (_, code) = collect_until_exit(&session, Duration::from_secs(10));
    assert_eq!(code, Some(7));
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

// ---- Phase 1.1 PTY lifecycle / backpressure ----

#[test]
fn blocked_input_drops_and_counts() {
    if !Path::new("/bin/sh").exists() {
        return;
    }
    // Child never reads stdin: input queue must fill, then drop (bounded),
    // never block the caller or grow without limit.
    let mut session =
        Session::spawn_with(Path::new("/bin/sh"), &["-c", "sleep 30"], 80, 24).unwrap();
    let chunk = vec![b'x'; 8192];
    let start = Instant::now();
    let mut saw_false = false;
    for _ in 0..8192 {
        if !session.write(&chunk) {
            saw_false = true;
            break;
        }
    }
    assert!(saw_false, "bounded queue must eventually refuse input");
    assert!(
        session.dropped_input_bytes() > 0,
        "dropped bytes must be counted, got {}",
        session.dropped_input_bytes()
    );
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "write() must not block"
    );
    session.terminate();
    let (_out, code) = collect_until_exit(&session, Duration::from_secs(10));
    assert!(code.is_some());
}

#[test]
fn rapid_output_no_loss_under_backpressure() {
    if !Path::new("/bin/sh").exists() {
        return;
    }
    // 3 MB of output exceeds the bounded event channel, forcing the reader
    // thread to block (backpressure). Consumer deliberately dawdles.
    // Nothing may be lost.
    let session = Session::spawn_with(
        Path::new("/bin/sh"),
        &["-c", "yes floodline | head -c 3000000"],
        80,
        24,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut all: Vec<u8> = Vec::new();
    let mut seen = 0usize;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out after {} bytes", all.len());
        match session.events.recv_timeout(remaining) {
            Ok(SessionEvent::Data(bytes)) => {
                all.extend_from_slice(&bytes);
                seen += 1;
                if seen.is_multiple_of(16) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            Ok(SessionEvent::Exited(_)) => break,
            Err(_) => panic!("channel closed before child exit after {} bytes", all.len()),
        }
    }
    // PTY ONLCR expands \n to \r\n, so raw byte count exceeds 3 MB;
    // the exact invariant is the count of complete "floodline" lines:
    // head -c 3000000 of "floodline\n" (10 bytes) == exactly 300000 lines.
    let occurrences = all.windows(9).filter(|w| *w == b"floodline").count();
    assert_eq!(
        occurrences,
        300_000,
        "lines lost under backpressure (bytes={})",
        all.len()
    );
}

#[test]
fn terminate_kills_descendants() {
    if !Path::new("/bin/sh").exists() {
        return;
    }
    let mut session = Session::spawn_with(
        Path::new("/bin/sh"),
        &["-c", "sleep 60 & echo GC:$!; wait"],
        80,
        24,
    )
    .unwrap();
    // Collect until we learn the grandchild pid.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut text = String::new();
    let mut gc_pid: Option<u32> = None;
    while gc_pid.is_none() {
        match session.events.recv_timeout(Duration::from_secs(2)) {
            Ok(SessionEvent::Data(bytes)) => {
                text.push_str(&String::from_utf8_lossy(&bytes));
                if let Some(pos) = text.find("GC:") {
                    let rest = &text[pos + 3..];
                    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                    gc_pid = digits.parse().ok();
                }
            }
            Ok(SessionEvent::Exited(_)) => panic!("child exited before GC reported"),
            Err(_) => assert!(
                Instant::now() < deadline,
                "timed out waiting for GC pid; got {text:?}"
            ),
        }
    }
    let gc_pid = gc_pid.unwrap();
    assert!(
        Path::new(&format!("/proc/{gc_pid}")).exists(),
        "grandchild {gc_pid} not running"
    );
    session.terminate();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Path::new(&format!("/proc/{gc_pid}")).exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !Path::new(&format!("/proc/{gc_pid}")).exists(),
        "grandchild {gc_pid} survived terminate() (orphan)"
    );
}

#[test]
fn resize_while_output_arriving() {
    if !Path::new("/bin/sh").exists() {
        return;
    }
    use pibble::terminal::new_pibble_engine;
    let session = Session::spawn_with(
        Path::new("/bin/sh"),
        &[
            "-c",
            "i=0; while [ $i -lt 4000 ]; do printf 'line-%s\\n' $i; i=$((i+1)); done",
        ],
        80,
        24,
    )
    .unwrap();
    let mut term = new_pibble_engine(80, 24, 20_000);
    let sizes: [(u16, u16); 4] = [(40, 10), (120, 40), (20, 5), (80, 24)];
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut batch = 0usize;
    let (mut last_cols, mut last_rows) = (80u16, 24u16);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for flood");
        match session.events.recv_timeout(remaining) {
            Ok(SessionEvent::Data(bytes)) => {
                let _ = term.feed(&bytes);
                batch += 1;
                if batch.is_multiple_of(7) {
                    let (c, r) = sizes[(batch / 7) % sizes.len()];
                    session.resize(c, r);
                    term.resize(c, r);
                    last_cols = c;
                    last_rows = r;
                }
            }
            Ok(SessionEvent::Exited(_)) => break,
            Err(_) => panic!("channel closed early"),
        }
    }
    assert_eq!(term.columns(), last_cols as usize);
    assert_eq!(term.rows(), last_rows as usize);
    let all = term.all_text();
    assert!(
        all.contains("floodline") || all.contains("line-0"),
        "early output lost"
    );
    assert!(all.contains("line-3999"), "tail output lost: {all:?}");
}

#[test]
fn accessibility_projection_under_sustained_output() {
    if !Path::new("/bin/sh").exists() {
        return;
    }
    use pibble::accessibility;
    use pibble::terminal::new_pibble_engine;
    let mut session = Session::spawn_with(
        Path::new("/bin/sh"),
        &[
            "-c",
            "i=0; while [ $i -lt 3000 ]; do printf 'line-%s\\n' $i; i=$((i+1)); done",
        ],
        80,
        24,
    )
    .unwrap();
    let mut term = new_pibble_engine(80, 24, 20_000);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out");
        match session.events.recv_timeout(remaining) {
            Ok(SessionEvent::Data(bytes)) => {
                let _ = term.feed(&bytes);
            }
            Ok(SessionEvent::Exited(_)) => break,
            Err(_) => panic!("channel closed early"),
        }
    }
    let text = term.all_text();
    let byte_pos = text.rfind("line-2999").expect("last line present");
    let char_pos = text[..byte_pos].chars().count() as u32;
    let (_s, _e, line) =
        accessibility::contents_at(&text, char_pos, accessibility::Granularity::Line);
    assert_eq!(line, "line-2999");
    // Caret sits after the final newline, i.e. at/after the last line.
    assert!(
        term.caret_offset() >= char_pos,
        "caret {} < {char_pos}",
        term.caret_offset()
    );
    session.terminate();
}
