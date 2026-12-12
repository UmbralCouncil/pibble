//! Pure keyboard translation: GTK keyval + modifiers → terminal bytes or a
//! widget action. Kept free of widget state so it is unit-testable.

use gtk4::gdk::{Key, ModifierType};

#[derive(Clone, Debug, PartialEq)]
pub enum KeyAction {
    /// Bytes to write to the PTY.
    Input(Vec<u8>),
    CopySelection,
    PasteClipboard,
    ScrollLines(i32),
}

fn ctrl() -> ModifierType {
    ModifierType::CONTROL_MASK
}
fn shift() -> ModifierType {
    ModifierType::SHIFT_MASK
}
fn alt() -> ModifierType {
    ModifierType::ALT_MASK
}

pub fn translate(key: Key, modifiers: ModifierType) -> Option<KeyAction> {
    let control = modifiers.intersects(ctrl());
    let shifted = modifiers.intersects(shift());
    let alt = modifiers.intersects(alt());
    let plain = |b: &[u8]| Some(KeyAction::Input(b.to_vec()));

    // Clipboard (explicit, terminal-style).
    if control && shifted && key == Key::c {
        return Some(KeyAction::CopySelection);
    }
    if control && shifted && key == Key::v {
        return Some(KeyAction::PasteClipboard);
    }
    if shifted && key == Key::Insert {
        return Some(KeyAction::PasteClipboard);
    }

    // Scrollback review.
    if key == Key::Page_Up {
        return Some(KeyAction::ScrollLines(i32::MAX / 2));
    }
    if key == Key::Page_Down {
        return Some(KeyAction::ScrollLines(i32::MIN / 2));
    }

    // Control combinations → control bytes (terminal semantics, so
    // Ctrl+C sends SIGINT via the PTY line discipline, it does not copy).
    if control {
        if let Some(ch) = key.to_unicode() {
            let lower = ch.to_ascii_lowercase();
            if lower.is_ascii_lowercase() {
                return plain(&[(lower as u8) - b'a' + 1]);
            }
            let byte = match ch {
                '@' => 0,
                '[' => 27,
                '\\' => 28,
                ']' => 29,
                '^' => 30,
                '_' => 31,
                '?' => 127,
                _ => return None,
            };
            return plain(&[byte]);
        }
        // Ctrl+special keys fall through to the special-key table below.
    }

    let alt_prefix = if alt { b"\x1b" as &[u8] } else { b"" as &[u8] };
    let prefix = |bytes: &[u8]| {
        let mut v = alt_prefix.to_vec();
        v.extend_from_slice(bytes);
        Some(KeyAction::Input(v))
    };

    let special: Option<&[u8]> = match key {
        Key::Return | Key::KP_Enter => Some(b"\r"),
        Key::BackSpace => Some(b"\x7f"),
        Key::Tab | Key::ISO_Left_Tab => {
            if shifted {
                Some(b"\x1b[Z")
            } else {
                Some(b"\t")
            }
        }
        Key::Escape => Some(b"\x1b"),
        Key::Delete => Some(b"\x1b[3~"),
        Key::Home => Some(b"\x1b[H"),
        Key::End => Some(b"\x1b[F"),
        Key::Up => Some(b"\x1b[A"),
        Key::Down => Some(b"\x1b[B"),
        Key::Right => Some(b"\x1b[C"),
        Key::Left => Some(b"\x1b[D"),
        Key::F1 => Some(b"\x1bOP"),
        Key::F2 => Some(b"\x1bOQ"),
        Key::F3 => Some(b"\x1bOR"),
        Key::F4 => Some(b"\x1bOS"),
        Key::F5 => Some(b"\x1b[15~"),
        Key::F6 => Some(b"\x1b[17~"),
        Key::F7 => Some(b"\x1b[18~"),
        Key::F8 => Some(b"\x1b[19~"),
        Key::F9 => Some(b"\x1b[20~"),
        Key::F10 => Some(b"\x1b[21~"),
        Key::F11 => Some(b"\x1b[23~"),
        Key::F12 => Some(b"\x1b[24~"),
        _ => None,
    };
    if let Some(bytes) = special {
        return prefix(bytes);
    }

    if !control {
        if let Some(ch) = key.to_unicode() {
            if !ch.is_control() {
                let mut v = alt_prefix.to_vec();
                let mut buf = [0u8; 4];
                v.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                return Some(KeyAction::Input(v));
            }
        }
    }
    None
}

/// Kitty keyboard protocol encoding (subset).
///
/// `modes` bit 0 = disambiguate (encode only ambiguous keys), bit 3 =
/// report all keys as escapes. Modifier encoding: 1 + (shift=1 | alt=2 |
/// ctrl=4 | meta=8). Returns `None` when the key should use legacy
/// encoding. Printable keys with no modifiers stay plain text unless
/// report-all is on.
pub fn encode_kitty(key: Key, modifiers: ModifierType, modes: u32) -> Option<Vec<u8>> {
    let shift = modifiers.intersects(ModifierType::SHIFT_MASK);
    let alt = modifiers.intersects(ModifierType::ALT_MASK);
    let ctrl = modifiers.intersects(ModifierType::CONTROL_MASK);
    let report_all = modes & 0b1000 != 0;
    let mut bits: u32 = 1;
    if shift {
        bits += 1;
    }
    if alt {
        bits += 2;
    }
    if ctrl {
        bits += 4;
    }
    let code: u32 = match key {
        Key::Escape => 27,
        Key::Return | Key::KP_Enter => 13,
        Key::BackSpace => 127,
        Key::Tab | Key::ISO_Left_Tab => 9,
        _ => match key.to_unicode() {
            Some(c) if !c.is_control() => {
                if ctrl {
                    // Ctrl+letter uses the unshifted letter codepoint.
                    c.to_ascii_lowercase() as u32
                } else {
                    c as u32
                }
            }
            _ => return None,
        },
    };
    let ambiguous = code == 27
        || (code == 13 && (shift || alt || ctrl))
        || (code == 127 && (ctrl || alt))
        || (code == 9 && (ctrl || alt))
        || ctrl
        || alt;
    if !report_all && !ambiguous {
        return None;
    }
    if !report_all && !ctrl && !alt && code > 31 {
        return None;
    }
    Some(format!("\x1b[{code};{bits}u").into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(a: KeyAction) -> Vec<u8> {
        match a {
            KeyAction::Input(b) => b,
            other => panic!("expected Input, got {other:?}"),
        }
    }

    #[test]
    fn arrows_and_enter() {
        assert_eq!(
            input(translate(Key::Up, ModifierType::empty()).unwrap()),
            b"\x1b[A"
        );
        assert_eq!(
            input(translate(Key::Return, ModifierType::empty()).unwrap()),
            b"\r"
        );
        assert_eq!(
            input(translate(Key::BackSpace, ModifierType::empty()).unwrap()),
            b"\x7f"
        );
    }

    #[test]
    fn ctrl_letter_is_control_byte_not_copy() {
        let m = ModifierType::CONTROL_MASK;
        assert_eq!(input(translate(Key::c, m).unwrap()), vec![3]);
        assert_eq!(input(translate(Key::m, m).unwrap()), vec![13]);
    }

    #[test]
    fn ctrl_shift_c_is_copy() {
        let m = ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK;
        assert_eq!(translate(Key::c, m), Some(KeyAction::CopySelection));
        let m2 = ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK;
        assert_eq!(translate(Key::v, m2), Some(KeyAction::PasteClipboard));
    }

    #[test]
    fn printable_and_alt() {
        assert_eq!(
            input(translate(Key::a, ModifierType::empty()).unwrap()),
            b"a"
        );
        assert_eq!(
            input(translate(Key::a, ModifierType::ALT_MASK).unwrap()),
            b"\x1ba"
        );
    }

    #[test]
    fn page_keys_scroll() {
        assert!(matches!(
            translate(Key::Page_Up, ModifierType::empty()),
            Some(KeyAction::ScrollLines(n)) if n > 0
        ));
    }
    #[test]
    fn kitty_disambiguate_encodes_ctrl_and_alt() {
        let ctrl = ModifierType::CONTROL_MASK;
        assert_eq!(encode_kitty(Key::c, ctrl, 1).unwrap(), b"\x1b[99;5u");
        let alt = ModifierType::ALT_MASK;
        assert_eq!(encode_kitty(Key::a, alt, 1).unwrap(), b"\x1b[97;3u");
        // Plain letters stay legacy under disambiguate-only.
        assert_eq!(encode_kitty(Key::a, ModifierType::empty(), 1), None);
        // Plain letters encode under report-all (bit 3).
        assert_eq!(
            encode_kitty(Key::a, ModifierType::empty(), 0b1001).unwrap(),
            b"\x1b[97;1u"
        );
        // Esc alone is ambiguous even with no modifiers.
        assert_eq!(
            encode_kitty(Key::Escape, ModifierType::empty(), 1).unwrap(),
            b"\x1b[27;1u"
        );
        // Shift+Return.
        let shift = ModifierType::SHIFT_MASK;
        assert_eq!(encode_kitty(Key::Return, shift, 1).unwrap(), b"\x1b[13;2u");
    }
}

/// Encode a mouse report for applications that enabled mouse reporting
/// (modes 1000/1002/1003; 1006 = SGR encoding).
/// `button` is the protocol button code (0 left, 1 middle, 2 right,
/// 64 wheel-up, 65 wheel-down) — motion adds 32. `col`/`row` are
/// 1-based cell coordinates, clamped to the encodable range.
pub fn mouse_report(button: u32, col: i32, row: i32, sgr: bool, release: bool) -> Vec<u8> {
    let col = col.clamp(1, 223);
    let row = row.clamp(1, 223);
    if sgr {
        let fin = if release && button < 64 { 'm' } else { 'M' };
        format!("\x1b[<{};{};{}{}", button, col, row, fin).into_bytes()
    } else {
        // X10: release is encoded as button 3.
        let code = if release && button < 64 { 3 } else { button };
        vec![
            0x1b,
            b'[',
            b'M',
            (code + 32) as u8,
            (col + 32) as u8,
            (row + 32) as u8,
        ]
    }
}

#[cfg(test)]
mod mouse_report_tests {
    use super::mouse_report;

    #[test]
    fn sgr_press_release_and_wheel() {
        assert_eq!(mouse_report(0, 10, 5, true, false), b"\x1b[<0;10;5M");
        assert_eq!(mouse_report(0, 10, 5, true, true), b"\x1b[<0;10;5m");
        assert_eq!(mouse_report(64, 10, 5, true, false), b"\x1b[<64;10;5M");
        // Wheel release stays 'M' (only press semantics for 64/65).
        assert_eq!(mouse_report(64, 10, 5, true, true), b"\x1b[<64;10;5M");
        // Motion = button + 32.
        assert_eq!(mouse_report(32, 1, 1, true, false), b"\x1b[<32;1;1M");
    }

    #[test]
    fn x10_encoding_and_release_button3() {
        assert_eq!(
            mouse_report(0, 1, 1, false, false),
            vec![0x1b, b'[', b'M', 32, 33, 33]
        );
        assert_eq!(
            mouse_report(2, 3, 4, false, true),
            vec![0x1b, b'[', b'M', 35, 35, 36]
        );
    }

    #[test]
    fn clamps_coordinates() {
        let v = mouse_report(0, 9999, -5, true, false);
        assert_eq!(v, b"\x1b[<0;223;1M");
    }
}
