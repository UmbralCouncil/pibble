use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{test::TermSize, Config, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
use portable_pty::{native_pty_system, CommandBuilder, PtySize, PtySystem};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

fn row(term: &Term<VoidListener>, line: i32) -> String {
    (0..term.columns())
        .map(|col| term.grid()[Line(line)][Column(col)].c)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn state_test() {
    let mut term = Term::new(Config::default(), &TermSize::new(8, 3), VoidListener);
    let mut processor = Processor::<StdSyncHandler>::new();
    processor.advance(&mut term, b"one\r\ntwo\r\nthree\r\nfour");
    assert_eq!(row(&term, 0), "two");
    assert_eq!(row(&term, 2), "four");
    assert_eq!(row(&term, -1), "one");
    assert_eq!(term.grid().history_size(), 1);
    processor.advance(&mut term, b"\x1b[?1049hALT");
    assert!(row(&term, 2).ends_with("ALT"));
    processor.advance(&mut term, b"\x1b[?1049l");
    assert_eq!(row(&term, 2), "four");
    term.resize(TermSize::new(10, 4));
    assert_eq!(term.columns(), 10);
    assert_eq!(term.screen_lines(), 4);
    println!("state: grid, scrollback, alternate screen, resize passed");
}

fn pty_test(shell: &str) {
    let system = native_pty_system();
    let pair = system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    pair.master
        .resize(PtySize {
            rows: 31,
            cols: 91,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    assert_eq!(pair.master.get_size().unwrap().rows, 31);
    assert_eq!(pair.master.get_size().unwrap().cols, 91);
    let mut command = CommandBuilder::new(shell);
    command.arg("-c");
    command.arg("read -r value; printf 'PTY:%s\\n' \"$value\"; stty size");
    let mut child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);
    let mut writer = pair.master.take_writer().unwrap();
    writer.write_all(b"hello\n").unwrap();
    writer.flush().unwrap();
    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut bytes = Vec::new();
    loop {
        let mut buf = [0_u8; 4096];
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(err) if err.raw_os_error() == Some(5) => break,
            Err(err) => panic!("PTY read: {err}"),
        }
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "{shell} exit: {status:?}");
    let output = String::from_utf8_lossy(&bytes);
    assert!(output.contains("PTY:hello"), "{shell} output: {output:?}");
    assert!(output.contains("31 91"), "{shell} size: {output:?}");
    let mut term = Term::new(Config::default(), &TermSize::new(91, 31), VoidListener);
    let mut parser = Processor::<StdSyncHandler>::new();
    parser.advance(&mut term, &bytes);
    assert!((0..31).any(|line| row(&term, line).contains("PTY:hello")));
    println!("pty: {shell} input, output, resize, exit, terminal state passed");
}

fn kill_test() {
    let system = native_pty_system();
    let pair = system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new("/run/current-system/sw/bin/sleep");
    command.arg("30");
    let mut child = pair.slave.spawn_command(command).unwrap();
    child.kill().unwrap();
    let status = child.wait().unwrap();
    assert!(!status.success());
    println!("pty: child termination passed");
}

fn signal_test() {
    let system = native_pty_system();
    let pair = system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new("/run/current-system/sw/bin/bash");
    command.arg("-c");
    command.arg("trap 'exit 130' INT; read -r value; exit 0");
    let mut child = pair.slave.spawn_command(command).unwrap();
    let mut killer = child.clone_killer();
    drop(pair.slave);
    let mut writer = pair.master.take_writer().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || sender.send(child.wait()).unwrap());
    std::thread::sleep(std::time::Duration::from_millis(100));
    writer.write_all(&[3]).unwrap();
    let status = match receiver.recv_timeout(std::time::Duration::from_secs(3)) {
        Ok(result) => result.unwrap(),
        Err(_) => {
            killer.kill().unwrap();
            waiter.join().unwrap();
            panic!("PTY Ctrl-C did not interrupt shell within 3 seconds");
        }
    };
    waiter.join().unwrap();
    assert_eq!(status.exit_code(), 130, "Ctrl-C exit: {status:?}");
    println!("pty: Ctrl-C delivered SIGINT to Bash and exit 130 passed");
}

fn unicode_test() {
    let samples = [
        ("CJK", "界".as_bytes()),
        ("combining", "e\u{301}".as_bytes()),
        ("emoji", "😀".as_bytes()),
        ("ZWJ", "👩\u{200d}💻".as_bytes()),
        ("bidi", "אב".as_bytes()),
        ("invalid UTF-8", &b"A\xffB"[..]),
    ];
    for (label, bytes) in samples {
        let mut term = Term::new(Config::default(), &TermSize::new(30, 3), VoidListener);
        let mut parser = Processor::<StdSyncHandler>::new();
        parser.advance(&mut term, bytes);
        let cells: String = (0..10)
            .map(|col| term.grid()[Line(0)][Column(col)].c)
            .collect();
        println!(
            "unicode: {label}: cursor={} cells={cells:?} extra={:?} flags={:?}",
            term.grid().cursor.point.column.0,
            term.grid()[Line(0)][Column(0)].zerowidth(),
            term.grid()[Line(0)][Column(0)].flags
        );
        match label {
            "CJK" => {
                assert_eq!(term.grid().cursor.point.column.0, 2);
                assert_eq!(term.grid()[Line(0)][Column(0)].c, '界');
            }
            "combining" => {
                assert_eq!(term.grid().cursor.point.column.0, 1);
                assert_eq!(
                    term.grid()[Line(0)][Column(0)].zerowidth(),
                    Some(&['\u{301}'][..])
                );
            }
            "emoji" => assert_eq!(term.grid().cursor.point.column.0, 2),
            "ZWJ" => assert_eq!(term.grid().cursor.point.column.0, 4),
            "bidi" => assert!(cells.starts_with("אב")),
            "invalid UTF-8" => assert!(cells.starts_with("A�B")),
            _ => unreachable!(),
        }
    }
}

fn throughput_test() {
    let mut config = Config::default();
    config.scrolling_history = 20_000;
    let mut term = Term::new(config, &TermSize::new(80, 24), VoidListener);
    let mut parser = Processor::<StdSyncHandler>::new();
    let start = Instant::now();
    let mut bytes = 0usize;
    for i in 0..100_000 {
        let line = format!("{i:06} sustained output abcdefghijklmnopqrstuvwxyz\r\n");
        bytes += line.len();
        parser.advance(&mut term, line.as_bytes());
    }
    let elapsed = start.elapsed().as_secs_f64();
    assert_eq!(term.grid().history_size(), 20_000);
    println!("throughput: lines=100000 bytes={bytes} seconds={elapsed:.3} MiB_per_s={:.2} retained_history={}", bytes as f64 / elapsed / 1_048_576.0, term.grid().history_size());
}

fn main() {
    state_test();
    for shell in [
        "/run/current-system/sw/bin/bash",
        "/etc/profiles/per-user/taptsecd/bin/zsh",
        "/run/current-system/sw/bin/fish",
    ] {
        if Path::new(shell).exists() {
            pty_test(shell);
        } else {
            println!("pty: {shell} unavailable, skipped");
        }
    }
    kill_test();
    signal_test();
    unicode_test();
    throughput_test();
}
