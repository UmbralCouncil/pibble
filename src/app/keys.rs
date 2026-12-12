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
    translate_with_cursor_mode(key, modifiers, false)
}

pub fn translate_with_cursor_mode(
    key: Key,
    modifiers: ModifierType,
    application_cursor: bool,
) -> Option<KeyAction> {
    let control = modifiers.intersects(ctrl());
    let shifted = modifiers.intersects(shift());
    let alt = modifiers.intersects(alt());
    let plain = |b: &[u8]| Some(KeyAction::Input(b.to_vec()));

    // Clipboard (explicit, terminal-style). Real key events carry an
    // uppercase keyval while Shift is held (Key::C, not Key::c), so compare
    // against the lowercased Unicode char, not the raw keyval.
    let lowered_char = key.to_unicode().map(|c| c.to_ascii_lowercase());
    if control && shifted && lowered_char == Some('c') {
        return Some(KeyAction::CopySelection);
    }
    if control && shifted && lowered_char == Some('v') {
        return Some(KeyAction::PasteClipboard);
    }
    if shifted && key == Key::Insert {
        return if control {
            Some(KeyAction::CopySelection)
        } else {
            Some(KeyAction::PasteClipboard)
        };
    }

    // Scrollback review. With Ctrl/Alt held, Page_Up/Page_Down belong to
    // the application (encoded below), not to our scrollback.
    if key == Key::Page_Up && !control && !alt {
        return Some(KeyAction::ScrollLines(i32::MAX / 2));
    }
    if key == Key::Page_Down && !control && !alt {
        return Some(KeyAction::ScrollLines(i32::MIN / 2));
    }

    // Home/End use SS3 in DEC application cursor mode. Modified keys use
    // xterm's CSI 1;modifier form, which shells and full-screen apps expect.
    if matches!(key, Key::Home | Key::End | Key::KP_Home | Key::KP_End) {
        let final_byte = if matches!(key, Key::Home | Key::KP_Home) {
            'H'
        } else {
            'F'
        };
        let modifier = 1 + u8::from(shifted) + 2 * u8::from(alt) + 4 * u8::from(control);
        let bytes = if modifier > 1 {
            format!("\x1b[1;{modifier}{final_byte}")
        } else if application_cursor {
            format!("\x1bO{final_byte}")
        } else {
            format!("\x1b[{final_byte}")
        };
        return Some(KeyAction::Input(bytes.into_bytes()));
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
                // Not a control-byte char (e.g. Delete/BackSpace report
                // codepoints 0x7f/0x08): fall through to the special-key
                // table below instead of dropping the key entirely.
                _ => 0,
            };
            if byte != 0 || ch == '@' {
                return plain(&[byte]);
            }
        }
        // Ctrl+special keys fall through to the special-key table below.
    }

    let alt_prefix = if alt { b"\x1b" as &[u8] } else { b"" as &[u8] };
    let prefix = |bytes: &[u8]| {
        let mut v = alt_prefix.to_vec();
        v.extend_from_slice(bytes);
        Some(KeyAction::Input(v))
    };

    // Special keys carry their modifiers in xterm form when modified
    // (CSI 1;{modifier}{final} / CSI {code};{modifier}~); unmodified keys
    // use the classic SS3 forms in DEC application cursor mode. The
    // modifier number already encodes Alt, so no extra ESC prefix is
    // added on the modified path.
    let modifier_param = 1 + u8::from(shifted) + 2 * u8::from(alt) + 4 * u8::from(control);
    let letter_key = |f: char| -> Vec<u8> {
        if modifier_param > 1 {
            format!("\x1b[1;{modifier_param}{f}").into_bytes()
        } else if application_cursor {
            format!("\x1bO{f}").into_bytes()
        } else {
            format!("\x1b[{f}").into_bytes()
        }
    };
    let tilde_key = |code: u32| -> Vec<u8> {
        if modifier_param > 1 {
            format!("\x1b[{code};{modifier_param}~").into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        }
    };
    let special: Option<Vec<u8>> = match key {
        Key::Return | Key::KP_Enter => Some(b"\r".to_vec()),
        Key::BackSpace => Some(if control {
            b"\x08".to_vec()
        } else {
            b"\x7f".to_vec()
        }),
        Key::Tab | Key::ISO_Left_Tab => {
            if shifted {
                Some(b"\x1b[Z".to_vec())
            } else {
                Some(b"\t".to_vec())
            }
        }
        Key::Escape => Some(b"\x1b".to_vec()),
        Key::Insert => Some(tilde_key(2)),
        Key::Delete => Some(tilde_key(3)),
        Key::Page_Up => Some(tilde_key(5)),
        Key::Page_Down => Some(tilde_key(6)),
        Key::Up => Some(letter_key('A')),
        Key::Down => Some(letter_key('B')),
        Key::Right => Some(letter_key('C')),
        Key::Left => Some(letter_key('D')),
        Key::F1 => Some(letter_key('P')),
        Key::F2 => Some(letter_key('Q')),
        Key::F3 => Some(letter_key('R')),
        Key::F4 => Some(letter_key('S')),
        Key::F5 => Some(tilde_key(15)),
        Key::F6 => Some(tilde_key(17)),
        Key::F7 => Some(tilde_key(18)),
        Key::F8 => Some(tilde_key(19)),
        Key::F9 => Some(tilde_key(20)),
        Key::F10 => Some(tilde_key(21)),
        Key::F11 => Some(tilde_key(23)),
        Key::F12 => Some(tilde_key(24)),
        _ => None,
    };
    if let Some(bytes) = special {
        // Keys with no xterm modifier encoding (Return, BackSpace, Tab,
        // Escape) keep the classic ESC-prefix for Alt (Alt+BackSpace is
        // ESC DEL); encoded keys carry Alt inside the modifier number.
        let unencoded = matches!(
            key,
            Key::Return | Key::KP_Enter | Key::BackSpace | Key::Tab | Key::ISO_Left_Tab | Key::Escape
        );
        return if modifier_param > 1 && !unencoded {
            Some(KeyAction::Input(bytes))
        } else {
            prefix(&bytes)
        };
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
    fn home_end_respect_cursor_mode_and_modifiers() {
        assert_eq!(
            input(translate(Key::Home, ModifierType::empty()).unwrap()),
            b"\x1b[H"
        );
        assert_eq!(
            input(translate(Key::KP_End, ModifierType::empty()).unwrap()),
            b"\x1b[F"
        );
        assert_eq!(
            input(translate_with_cursor_mode(Key::Home, ModifierType::empty(), true).unwrap()),
            b"\x1bOH"
        );
        assert_eq!(
            input(translate_with_cursor_mode(Key::End, ModifierType::CONTROL_MASK, true).unwrap()),
            b"\x1b[1;5F"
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
    fn ctrl_shift_uppercase_keyvals_are_clipboard() {
        // Real hardware events report Key::C/Key::V while Shift is held.
        let m = ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK;
        assert_eq!(translate(Key::C, m), Some(KeyAction::CopySelection));
        assert_eq!(translate(Key::V, m), Some(KeyAction::PasteClipboard));
        assert_eq!(
            translate(Key::Insert, m),
            Some(KeyAction::CopySelection)
        );
        // Other Ctrl+Shift+letters stay control bytes, not clipboard.
        assert_eq!(input(translate(Key::A, m).unwrap()), vec![1]);
    }

    #[test]
    fn modified_special_keys_use_xterm_modifier_encoding() {
        let ctrl = ModifierType::CONTROL_MASK;
        let alt = ModifierType::ALT_MASK;
        let shift = ModifierType::SHIFT_MASK;
        assert_eq!(
            input(translate(Key::Left, ctrl).unwrap()),
            b"\x1b[1;5D"
        );
        assert_eq!(input(translate(Key::Up, alt).unwrap()), b"\x1b[1;3A");
        assert_eq!(
            input(translate(Key::Down, shift).unwrap()),
            b"\x1b[1;2B"
        );
        assert_eq!(
            input(translate(Key::Delete, ctrl).unwrap()),
            b"\x1b[3;5~"
        );
        assert_eq!(input(translate(Key::F5, ctrl).unwrap()), b"\x1b[15;5~");
        assert_eq!(input(translate(Key::F1, alt).unwrap()), b"\x1b[1;3P");
        assert_eq!(
            input(translate(Key::Page_Down, ctrl).unwrap()),
            b"\x1b[6;5~"
        );
        assert_eq!(
            input(translate(Key::Insert, ModifierType::empty()).unwrap()),
            b"\x1b[2~"
        );
        assert_eq!(
            input(translate(Key::BackSpace, ctrl).unwrap()),
            b"\x08"
        );
        // Alt+BackSpace keeps the classic ESC DEL form.
        assert_eq!(
            input(translate(Key::BackSpace, alt).unwrap()),
            b"\x1b\x7f"
        );
        // Application-cursor mode applies to unmodified arrows too.
        assert_eq!(
            input(translate_with_cursor_mode(
                Key::Right,
                ModifierType::empty(),
                true
            )
            .unwrap()),
            b"\x1bOC"
        );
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
