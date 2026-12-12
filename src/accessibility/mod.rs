//! Pure helpers for the accessible-text projection.
//!
//! All offsets are Unicode character (scalar) offsets into the plain-text
//! projection produced by [`crate::terminal::TerminalEngine::all_text`],
//! matching `GtkAccessibleText` semantics. These functions are GTK-free so
//! they can be unit-tested; the widget maps its vfuncs onto them.
//!
//! Granularity: `Char`, `Word`, and `Line` are implemented properly.
//! `Sentence` and `Paragraph` are approximations (sentence = up to terminal
//! punctuation; paragraph = up to a blank line) and are documented as such.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Granularity {
    Char,
    Word,
    Line,
    Paragraph,
    Sentence,
}

/// Minimal changed character range between two text projections.
/// Returns `(start, old_end, new_end)` for remove/insert notifications.
pub fn changed_range(old: &str, new: &str) -> Option<(u32, u32, u32)> {
    if old == new {
        return None;
    }
    let start = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let old_len = old.chars().count();
    let new_len = new.chars().count();
    let suffix = old
        .chars()
        .rev()
        .zip(new.chars().rev())
        .take((old_len - start).min(new_len - start))
        .take_while(|(a, b)| a == b)
        .count();
    Some((
        start as u32,
        (old_len - suffix) as u32,
        (new_len - suffix) as u32,
    ))
}

fn char_vec(text: &str) -> Vec<char> {
    text.chars().collect()
}

/// Slice `text` by character offsets `[start, end)`, clamped.
pub fn slice_chars(text: &str, start: u32, end: u32) -> String {
    let chars = char_vec(text);
    let start = (start as usize).min(chars.len());
    let end = (end as usize).min(chars.len());
    if end <= start {
        return String::new();
    }
    chars[start..end].iter().collect()
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Return `(range_start, range_end, substring)` for `granularity` at `offset`.
pub fn contents_at(text: &str, offset: u32, granularity: Granularity) -> (u32, u32, String) {
    let chars = char_vec(text);
    let len = chars.len();
    let offset = (offset as usize).min(len);
    let (mut start, mut end) = (offset, offset);

    match granularity {
        Granularity::Char => {
            if offset < len {
                end = offset + 1;
            } else if len > 0 {
                start = len - 1;
                end = len;
            }
        }
        Granularity::Line => {
            while start > 0 && chars[start - 1] != '\n' {
                start -= 1;
            }
            while end < len && chars[end] != '\n' {
                end += 1;
            }
        }
        Granularity::Word => {
            // Expand over the run of word chars (or whitespace/punct run)
            // containing the offset.
            if offset < len {
                let in_word = is_word_char(chars[offset]);
                while start > 0 && is_word_char(chars[start - 1]) == in_word && in_word {
                    start -= 1;
                }
                while end < len && is_word_char(chars[end]) == in_word && in_word {
                    end += 1;
                }
                if !in_word {
                    // On whitespace/punctuation: return that single char run
                    // start..start+1's contiguous same-class run.
                    let cls = |c: char| {
                        if c.is_whitespace() {
                            0
                        } else if is_word_char(c) {
                            1
                        } else {
                            2
                        }
                    };
                    let k = cls(chars[offset]);
                    while start > 0 && cls(chars[start - 1]) == k {
                        start -= 1;
                    }
                    while end < len && cls(chars[end]) == k {
                        end += 1;
                    }
                }
            }
        }
        Granularity::Sentence => {
            while start > 0 && !matches!(chars[start - 1], '.' | '!' | '?' | '\n') {
                start -= 1;
            }
            while end < len && !matches!(chars[end], '.' | '!' | '?' | '\n') {
                end += 1;
            }
            if end < len {
                end += 1; // include the terminator
            }
        }
        Granularity::Paragraph => {
            // Up to a blank line (two consecutive newlines).
            while start > 0 {
                if chars[start - 1] == '\n' && (start < 2 || chars[start - 2] == '\n') {
                    break;
                }
                start -= 1;
            }
            while end < len {
                if chars[end] == '\n' && (end + 1 >= len || chars[end + 1] == '\n') {
                    break;
                }
                end += 1;
            }
        }
    }

    let substring: String = if end > start {
        chars[start..end].iter().collect()
    } else {
        String::new()
    };
    (start as u32, end as u32, substring)
}

/// Line (0-based) containing character `offset`.
pub fn line_of_offset(text: &str, offset: u32) -> usize {
    text.chars()
        .take(offset as usize)
        .filter(|c| *c == '\n')
        .count()
}

/// `(line_start_offset, line_end_offset_excl_newline)` for a line index.
pub fn line_range(text: &str, line_idx: usize) -> (u32, u32) {
    let chars = char_vec(text);
    let mut line = 0usize;
    let mut start = 0usize;
    for (i, c) in chars.iter().enumerate() {
        if line == line_idx {
            start = i;
            break;
        }
        if *c == '\n' {
            line += 1;
        }
    }
    if line < line_idx {
        return (chars.len() as u32, chars.len() as u32);
    }
    let mut end = start;
    while end < chars.len() && chars[end] != '\n' {
        end += 1;
    }
    (start as u32, end as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "hello world\nsecond line here\nbye";

    #[test]
    fn slice_clamps() {
        assert_eq!(slice_chars(TEXT, 0, 5), "hello");
        assert_eq!(slice_chars(TEXT, 6, 11), "world");
        assert_eq!(slice_chars(TEXT, 100, 200), "");
        assert_eq!(slice_chars(TEXT, 5, 2), "");
    }

    #[test]
    fn contents_at_line_and_char() {
        let (s, e, sub) = contents_at(TEXT, 14, Granularity::Line);
        assert_eq!(sub, "second line here");
        assert_eq!((s, e), (12, 28));
        let (s, e, sub) = contents_at(TEXT, 1, Granularity::Char);
        assert_eq!((s, e, sub.as_str()), (1, 2, "e"));
    }

    #[test]
    fn contents_at_word() {
        let (_, _, sub) = contents_at(TEXT, 7, Granularity::Word);
        assert_eq!(sub, "world");
        let (_, _, sub) = contents_at(TEXT, 0, Granularity::Word);
        assert_eq!(sub, "hello");
    }

    #[test]
    fn unicode_offsets_are_scalars() {
        let (s, e, sub) = contents_at("café 世界 😀", 5, Granularity::Char);
        assert_eq!((s, e), (5, 6));
        assert_eq!(sub, "世");
        assert_eq!(slice_chars("café", 0, 4), "café");
    }

    #[test]
    fn changed_range_tracks_input_before_later_lines() {
        assert_eq!(changed_range("$ \nnext", "$ a\nnext"), Some((2, 2, 3)));
        assert_eq!(changed_range("$ a\nnext", "$ a1\nnext"), Some((3, 3, 4)));
        assert_eq!(changed_range("$ a1\nnext", "$ b1\nnext"), Some((2, 3, 3)));
        assert_eq!(changed_range("$ é\nnext", "$ 😀\nnext"), Some((2, 3, 3)));
        assert_eq!(changed_range("same", "same"), None);
    }

    #[test]
    fn line_ranges() {
        assert_eq!(line_range(TEXT, 0), (0, 11));
        assert_eq!(line_range(TEXT, 2), (29, 32));
        assert_eq!(line_of_offset(TEXT, 12), 1);
    }
}
