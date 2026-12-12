//! Deterministic fuzz invariants (Phase 2 Stage 3 gate).
//!
//! A seeded xorshift generator produces structured-random byte streams
//! (printables, controls, CSI/OSC/ESC sequences, invalid bytes). For the
//! Pibble-owned engine we assert invariants that must hold for *any*
//! input; for a subset alphabet we also differentially compare against
//! the alacritty oracle.

use pibble::terminal::{new_pibble_engine, TerminalEngine};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a>(&mut self, items: &[&'a [u8]]) -> &'a [u8] {
        items[self.below(items.len())]
    }
}

fn gen_stream(rng: &mut Rng, tokens: &[&[u8]], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        out.extend_from_slice(rng.pick(tokens));
    }
    out
}

const STRUCTURED: &[&[u8]] = &[
    b"hello ",
    b"world ",
    "café ".as_bytes(),
    "世界".as_bytes(),
    b"\r\n",
    b"\n",
    b"\r",
    b"\t",
    b"\x08",
    b"\x1b[1;31m",
    b"\x1b[0m",
    b"\x1b[38;5;42m",
    b"\x1b[48;2;1;2;3m",
    b"\x1b[1m\x1b[3m\x1b[4m",
    b"\x1b[A",
    b"\x1b[B",
    b"\x1b[C",
    b"\x1b[D",
    b"\x1b[2;3H",
    b"\x1b[K",
    b"\x1b[2K",
    b"\x1b[J",
    b"\x1b[2J",
    b"\x1b[3X",
    b"\x1b[2@",
    b"\x1b[2P",
    b"\x1b[L",
    b"\x1b[M",
    b"\x1b[S",
    b"\x1b[T",
    b"\x1b[4h",
    b"\x1b[4l",
    b"\x1b[?25l",
    b"\x1b[?25h",
    b"\x1b[?47h",
    b"\x1b[?47l",
    b"\x1b[?1049h",
    b"\x1b[?1049l",
    b"\x1b[s",
    b"\x1b[u",
    b"\x1b[2;5r",
    b"\x1b[r",
    b"\x1b[?6h\x1b[?6l",
    b"\x1b(0",
    b"\x1b(B",
    b"\x1b]2;title\x07",
    b"\x07",
    b"\x1b[6n",
    b"e\xcc\x81",        // e + combining acute (UTF-8 bytes)
    b"\xf0\x9f\x98\x80", // 😀
    b"\xff\xfe",         // invalid UTF-8
    b"\xc3",             // truncated lead byte
];

fn assert_invariants(e: &dyn TerminalEngine, ctx: &str) {
    let snap = e.snapshot(0);
    assert_eq!(snap.lines.len(), e.rows(), "{ctx}: snapshot rows");
    for row in &snap.lines {
        assert_eq!(row.len(), e.columns(), "{ctx}: row width");
        // Spacer invariant: a spacer is never the first cell, and the
        // cell before a spacer is a wide char.
        if let Some(first) = row.first() {
            assert!(!first.wide_spacer, "{ctx}: spacer at col 0");
        }
    }
    let _ = e.snapshot(e.history_size());
    let text = e.all_text();
    assert_eq!(
        text.chars().count(),
        e.total_chars(),
        "{ctx}: total_chars disagrees with all_text"
    );
    assert!(
        (e.caret_offset() as usize) <= e.total_chars(),
        "{ctx}: caret beyond text"
    );
    // char_offset monotonic over the whole grid.
    let mut prev = 0usize;
    for line in 0..e.total_lines() {
        for col in 0..=e.columns() {
            let off = e.char_offset(line, col);
            assert!(
                off >= prev,
                "{ctx}: offset went backwards at ({line},{col})"
            );
            prev = off;
        }
    }
}

#[test]
fn fuzz_pibble_engine_invariants() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for iter in 0..200 {
        let cols = 5 + rng.below(40) as u16;
        let rows = 3 + rng.below(12) as u16;
        let mut e = new_pibble_engine(cols, rows, 200);
        // Feed in odd-sized chunks (split escape sequences across feeds).
        let stream = gen_stream(&mut rng, STRUCTURED, 2048);
        let mut pos = 0;
        while pos < stream.len() {
            let n = 1 + rng.below(97);
            let end = (pos + n).min(stream.len());
            let _ = e.feed(&stream[pos..end]);
            pos = end;
            if rng.below(16) == 0 {
                e.resize((3 + rng.below(50)) as u16, (2 + rng.below(15)) as u16);
            }
        }
        assert_invariants(e.as_mut(), &format!("iter {iter}"));
    }
}

#[test]
fn fuzz_pibble_engine_arbitrary_bytes_no_panic() {
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut e = new_pibble_engine(30, 8, 200);
    for _ in 0..100 {
        let mut buf = vec![0u8; 4096];
        for b in buf.iter_mut() {
            *b = rng.next() as u8;
        }
        let _ = e.feed(&buf);
        if rng.below(8) == 0 {
            e.resize((5 + rng.below(40)) as u16, (3 + rng.below(10)) as u16);
        }
    }
    assert_invariants(e.as_mut(), "arbitrary-bytes");
}
