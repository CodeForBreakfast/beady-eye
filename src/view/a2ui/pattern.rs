//! A2UI's regex dialect, written as `regex-lite` reads it.
//!
//! The dialect is a portable subset of ECMAScript patterns in Unicode mode
//! with no flags. `regex-lite` reads most of it alike. Where the two differ,
//! this writes the pattern so that `regex-lite` matches what ECMAScript
//! would: `.` matches no line terminator, `\s` is ECMAScript's whitespace,
//! `\0`, `\cX`, a class's `\b` and a surrogate pair written as two `\u`
//! escapes are the characters ECMAScript names by them, and a class holds its characters literally. A group that is not a plain
//! `(?:…)` group, such as a lookahead, and an escape that ECMAScript does
//! not allow or `regex-lite` reads otherwise, such as `\A` or `\p{L}`, is
//! not written at all, so the pattern matches nothing. Nor is a quantifier
//! after a quantifier, such as `a++`, other than the `?` that makes one
//! lazy.

use std::iter::Peekable;
use std::str::Chars;

/// What ECMAScript's `\s` matches, as the inside of a class.
const SPACE: &str =
    r"\t\n\x0B\x0C\r \xA0\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// What ECMAScript's `\S` matches, as the inside of a class: every code
/// point `SPACE` leaves out.
const NOT_SPACE: &str = r"\x00-\x08\x0E-\x1F\x21-\x9F\xA1-\x{167F}\x{1681}-\x{1FFF}\x{200B}-\x{2027}\x{202A}-\x{202E}\x{2030}-\x{205E}\x{2060}-\x{2FFF}\x{3001}-\x{FEFE}\x{FF00}-\x{10FFFF}";

/// The escapes ECMAScript's Unicode mode allows that `regex-lite` reads
/// alike as written: the classes, the assertions, the control characters
/// and the syntax characters.
const PASSED_ESCAPES: &str = r"dDwWbBfnrtv^$\.*+?()[]{}|/";

/// The escapes that stand for a set of characters rather than one, which a
/// range cannot start or end on.
const SETS: &str = "dDsSwW";

/// The line terminators ECMAScript's `.` does not match, as the inside of a
/// class.
const LINE_TERMINATORS: &str = r"\n\r\x{2028}\x{2029}";

/// How the last thing written outside a class was quantified.
#[derive(Clone, Copy)]
enum Quantified {
    Greedily,
    Lazily,
}

/// `pattern` as `regex-lite` reads it to match what ECMAScript would, or
/// nothing where it holds what `regex-lite` cannot match alike.
pub(super) fn written(pattern: &str) -> Option<String> {
    let mut written = String::new();
    let mut in_class = false;
    let mut quantified = None;
    let mut chars = pattern.chars().peekable();
    // Whether the class's last atom could start a range, whether it is a
    // set, and whether the next atom ends a range. Every hyphen that is not
    // a range's own is written escaped, so `regex-lite` reads none as a
    // range or an operator.
    let (mut after_an_atom, mut after_a_set, mut ending_a_range) = (false, false, false);
    while let Some(c) = chars.next() {
        let follows_a_quantifier = quantified.take();
        if !in_class && (matches!(c, '*' | '+' | '?') || (c == '{' && a_count_follows(&chars))) {
            // `regex-lite` reads a quantifier after a quantifier as
            // repeating it, where ECMAScript allows only the `?` that makes
            // one lazy.
            quantified = match (follows_a_quantifier, c) {
                (None, _) => Some(Quantified::Greedily),
                (Some(Quantified::Greedily), '?') => Some(Quantified::Lazily),
                _ => return None,
            };
            written.push(c);
            if c == '{' {
                written.extend(chars.by_ref().take_while(|&d| d != '}'));
                written.push('}');
            }
            continue;
        }
        let was_in_class = in_class;
        let could_start_a_range = std::mem::take(&mut after_an_atom);
        let follows_a_set = std::mem::take(&mut after_a_set);
        let ends_a_range = std::mem::take(&mut ending_a_range);
        let a_set = in_class && c == '\\' && chars.peek().is_some_and(|&e| SETS.contains(e));
        if ends_a_range && a_set {
            return None;
        }
        match c {
            '\\' => match chars.next()? {
                's' if in_class => written.push_str(SPACE),
                's' => written.push_str(&format!("[{SPACE}]")),
                'S' if in_class => written.push_str(NOT_SPACE),
                'S' => written.push_str(&format!("[{NOT_SPACE}]")),
                '0' if chars.peek().is_some_and(char::is_ascii_digit) => return None,
                '0' => written.push_str(r"\x00"),
                'b' if in_class => written.push_str(r"\x08"),
                'c' => {
                    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
                    written.push_str(&format!(r"\x{:02X}", letter as u32 % 32));
                }
                'x' => written.push_str(&format!(r"\x{}", hex_digits(&mut chars, 2)?)),
                'u' => match paired_surrogates(&mut chars) {
                    Some(paired) => written.push_str(&format!(r"\x{{{:X}}}", paired as u32)),
                    None if chars.next_if_eq(&'{').is_some() => {
                        let digits: String =
                            std::iter::from_fn(|| chars.next_if(char::is_ascii_hexdigit)).collect();
                        chars.next_if_eq(&'}')?;
                        written.push_str(&format!(r"\u{{{digits}}}"));
                    }
                    None => written.push_str(&format!(r"\u{}", hex_digits(&mut chars, 4)?)),
                },
                'B' if in_class => return None,
                escaped if PASSED_ESCAPES.contains(escaped) || (escaped == '-' && in_class) => {
                    written.push('\\');
                    written.push(escaped);
                }
                _ => return None,
            },
            '[' if in_class => written.push_str(r"\["),
            '&' | '~' if in_class => {
                written.push('\\');
                written.push(c);
            }
            '-' if in_class
                && could_start_a_range
                && chars.peek().is_some_and(|&next| next != ']') =>
            {
                if follows_a_set {
                    return None;
                }
                written.push('-');
                ending_a_range = true;
                continue;
            }
            '-' if in_class => written.push_str(r"\-"),
            ']' if in_class => {
                in_class = false;
                written.push(']');
            }
            '[' => {
                let negated = chars.next_if_eq(&'^').is_some();
                if chars.next_if_eq(&']').is_some() {
                    // ECMAScript's `[]` matches nothing, and `[^]` anything.
                    written.push_str(if negated { r"(?s:.)" } else { r"(?:\b\B)" });
                } else {
                    in_class = true;
                    written.push_str(if negated { "[^" } else { "[" });
                }
            }
            '(' if !in_class && chars.peek() == Some(&'?') => {
                chars.next();
                if chars.next()? != ':' {
                    return None;
                }
                written.push_str("(?:");
            }
            '.' if !in_class => written.push_str(&format!("[^{LINE_TERMINATORS}]")),
            _ => written.push(c),
        }
        if was_in_class && in_class {
            after_an_atom = !ends_a_range;
            after_a_set = a_set;
        }
    }
    Some(written)
}

/// Whether `chars`, just past a `{`, hold the rest of a counted
/// quantifier: digits, then a comma and digits or neither, then `}`.
fn a_count_follows(chars: &Peekable<Chars>) -> bool {
    let mut chars = chars.clone();
    let digits = |chars: &mut Peekable<Chars>| {
        std::iter::from_fn(|| chars.next_if(char::is_ascii_digit)).count()
    };
    if digits(&mut chars) == 0 {
        return false;
    }
    if chars.next_if_eq(&',').is_some() {
        digits(&mut chars);
    }
    chars.next() == Some('}')
}

/// The character a surrogate pair names, where `chars`, just past a `\u`,
/// holds the four hex digits of a high surrogate and then a low one
/// written as a `\u` escape too. Reads past the pair only where it is one.
fn paired_surrogates(chars: &mut Peekable<Chars>) -> Option<char> {
    let unit = |ahead: &mut Peekable<Chars>| {
        hex_digits(ahead, 4).and_then(|hex| u32::from_str_radix(&hex, 16).ok())
    };
    let mut ahead = chars.clone();
    let high = unit(&mut ahead).filter(|high| (0xD800..0xDC00).contains(high))?;
    if ahead.next() != Some('\\') || ahead.next() != Some('u') {
        return None;
    }
    let low = unit(&mut ahead).filter(|low| (0xDC00..0xE000).contains(low))?;
    *chars = ahead;
    char::from_u32(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00))
}

/// The `count` hex digits `chars` starts with, or nothing where it starts
/// with fewer.
fn hex_digits(chars: &mut Peekable<Chars>, count: usize) -> Option<String> {
    let digits: String = std::iter::from_fn(|| chars.next_if(char::is_ascii_hexdigit))
        .take(count)
        .collect();
    (digits.len() == count).then_some(digits)
}

#[cfg(test)]
mod tests {
    use regex_lite::Regex;

    use super::*;

    fn matches(pattern: &str, value: &str) -> bool {
        let written = written(pattern).expect("the pattern is written");
        Regex::new(&written)
            .expect("regex-lite reads it")
            .is_match(value)
    }

    #[test]
    fn a_dot_matches_no_line_terminator() {
        assert!(matches("^.$", "a"));
        for terminator in ["\n", "\r", "\u{2028}", "\u{2029}"] {
            assert!(!matches("^.$", terminator), "{terminator:?}");
        }
    }

    #[test]
    fn a_space_is_ecmascripts_whitespace() {
        for space in [" ", "\t", "\u{A0}", "\u{2003}", "\u{3000}", "\u{FEFF}"] {
            assert!(matches(r"^\s$", space), "{space:?}");
            assert!(matches(r"^[\s]$", space), "{space:?}");
            assert!(!matches(r"^\S$", space), "{space:?}");
        }
        assert!(matches(r"^\S$", "a"));
        assert!(matches(r"^[\S]$", "a"));
        assert!(!matches(r"^[\S]$", "\u{3000}"));
        assert!(matches(r"^[^\S]$", "\u{3000}"));
        assert!(matches(r"^[\s\S]+$", "a \u{2028}b"));
    }

    #[test]
    fn every_character_is_a_space_or_not_one() {
        let regex = |pattern: &str| {
            Regex::new(&written(pattern).expect("the pattern is written")).expect("it reads")
        };
        let (space, not_space) = (regex(r"^\s$"), regex(r"^\S$"));
        for c in (0..=0x10FFFF).filter_map(char::from_u32) {
            let c = c.to_string();
            assert_ne!(space.is_match(&c), not_space.is_match(&c), "{c:?}");
        }
    }

    #[test]
    fn a_class_holds_its_characters_literally() {
        assert!(matches("^[[]$", "["));
        assert!(matches("^[a&&b]$", "&"));
        assert!(matches("^[~~]$", "~"));
        assert!(matches("^[.]$", "."));
        assert!(!matches("^[.]$", "a"));
    }

    #[test]
    fn an_empty_class_matches_nothing_and_its_negation_anything() {
        assert!(!matches("a[]", "a"));
        assert!(matches("^a[^]$", "a\n"));
    }

    /// ECMAScript's character escapes match the character they name, in a
    /// class or out of one, and `\\b` in a class is a backspace.
    #[test]
    fn a_character_escape_matches_the_character_it_names() {
        assert!(matches(r"^\0$", "\0"));
        assert!(matches(r"^[\0]$", "\0"));
        assert!(matches(r"^[\b]$", "\u{8}"));
        assert!(!matches(r"^[\b]$", "b"));
        assert!(matches(r"^a\b", "a b"));
        assert!(matches(r"^\cJ$", "\n"));
        assert!(matches(r"^[\cj]$", "\n"));
        assert!(matches(r"^\u0041\u{1F600}\x41$", "A\u{1F600}A"));
        assert!(matches(r"^\/[\-]$", "/-"));
        assert!(matches(r"^\f\v\t\n\r$", "\u{C}\u{B}\t\n\r"));
        assert!(matches(r"^\d\D\w\W$", "1a_-"));
        assert!(matches(r"^a\B", "ab"));
        assert!(matches(
            r"^\^\$\\\.\*\+\?\(\)\[\]\{\}\|$",
            r"^$\.*+?()[]{}|"
        ));
        assert_eq!(written(r"\01"), None);
        assert_eq!(written(r"\c1"), None);
    }

    /// A class escape such as `\d` stands for a set, so a range cannot start
    /// or end on one, and a hyphen beside one where no range can be is a
    /// character.
    #[test]
    fn a_range_cannot_start_or_end_on_a_set() {
        for pattern in [r"[\s-z]", r"[\d-z]", r"[a-\d]", r"[\S--]", r"[\w-\x7A]"] {
            assert_eq!(written(pattern), None, "{pattern}");
        }
        assert!(matches(r"^[\w-]$", "-"));
        assert!(matches(r"^[-\w]$", "-"));
        for inside in ["5", "-", "b"] {
            assert!(matches(r"^[a-c-\d]$", inside), "{inside}");
        }
        assert!(matches(r"^[\d\-z]$", "-"));
    }

    /// An escape ECMAScript's Unicode mode does not allow is not written,
    /// nor one `regex-lite` cannot read alike, so its pattern matches
    /// nothing.
    #[test]
    fn an_escape_ecmascript_does_not_read_alike_is_not_written() {
        for pattern in [
            r"\Aabc\z", r"a\-", r"[\B]", r"\a", r"\e", r"\pL", r"\p{L}", r"\_", r"\=",
        ] {
            assert_eq!(written(pattern), None, "{pattern}");
        }
        assert_eq!(written(r"(a)\1"), None);
    }

    /// Two `\u` escapes that are a surrogate pair name one character, in a
    /// class or out of one.
    #[test]
    fn a_surrogate_pair_of_escapes_is_one_character() {
        assert!(matches(r"^\uD83D\uDE00$", "\u{1F600}"));
        assert!(matches(r"^[\uD83D\uDE00]$", "\u{1F600}"));
        assert!(matches(r"^[\uD83D\uDE00-\uD83D\uDE4F]$", "\u{1F642}"));
        assert!(!matches(r"^[\uD83D\uDE00-\uD83D\uDE4F]$", "\u{1F650}"));
        assert!(matches(r"^\u0041(?:\uD83D\uDE00)?$", "A"));
    }

    /// An escaped hyphen is a character a range can start from, so the
    /// hyphen after it is the range's own.
    #[test]
    fn a_range_can_start_from_an_escaped_hyphen() {
        for inside in ["-", ".", "/", "0"] {
            assert!(matches(r"^[\--0]$", inside), "{inside}");
        }
        assert!(!matches(r"^[\--0]$", "a"));
    }

    /// A hyphen between two characters is a range, and any other hyphen is
    /// a character, a range's own end included.
    #[test]
    fn a_hyphen_is_a_range_only_between_two_characters() {
        for inside in ["-", ".", "/", "0"] {
            assert!(matches(r"^[--0]$", inside), "{inside}");
        }
        assert!(!matches(r"^[--0]$", "a"));
        for inside in [",", "-"] {
            assert!(matches(r"^[!--]$", inside), "{inside}");
        }
        assert!(matches(r"^[a-c-e]$", "-"));
        assert!(!matches(r"^[a-c-e]$", "d"));
        assert!(matches(r"^[a-]$", "-"));
        assert!(matches(r"^[---]$", "-"));
    }

    /// An escape that names a character by its code point is one atom, so
    /// a range can end on it and the hyphen after that range is a character.
    #[test]
    fn a_range_can_end_on_a_code_point_escape() {
        for inside in ["0", "b", "-", "e"] {
            assert!(matches(r"^[a-\x63--e]$", inside), "{inside}");
        }
        assert!(!matches(r"^[a-\x63--e]$", "f"));
        for inside in ["0", "b", "-", "e"] {
            assert!(matches(r"^[a-\u0063--e]$", inside), "{inside}");
        }
        assert!(!matches(r"^[a-\u0063--e]$", "f"));
        for inside in ["0", "b", "-", "e"] {
            assert!(matches(r"^[a-\u{63}--e]$", inside), "{inside}");
        }
        assert!(!matches(r"^[a-\u{63}--e]$", "f"));
        assert_eq!(written(r"\x6"), None);
        assert_eq!(written(r"\u006"), None);
    }

    /// An empty class is one atom, so a quantifier after it repeats the
    /// whole of it.
    #[test]
    fn a_quantifier_after_an_empty_class_repeats_the_whole_class() {
        assert!(matches("^a[]*b$", "ab"));
        assert!(matches("^a[]?b$", "ab"));
        assert!(!matches("^a[]+b$", "ab"));
    }

    #[test]
    fn only_a_plain_group_is_written() {
        assert!(matches("^(?:ab)+$", "abab"));
        assert_eq!(written("(?=a)"), None);
        assert_eq!(written("(?i)a"), None);
        assert_eq!(written("(?<n>a)"), None);
    }

    /// ECMAScript lets a quantifier be made lazy by one `?` after it, and
    /// rejects any other quantifier after a quantifier.
    #[test]
    fn a_quantifier_cannot_follow_a_quantifier_except_as_its_laziness() {
        for pattern in ["a++", "a*+", "a?*", "a{2}+", "a+{2}", "a+??", "a{2,3}?*"] {
            assert_eq!(written(pattern), None, "{pattern}");
        }
        assert!(matches("^a+?$", "aaa"));
        assert!(matches("^a??b$", "b"));
        assert!(matches("^a{2,3}?$", "aaa"));
        assert!(matches(r"^a\++$", "a++"));
        assert!(matches("^[+]+$", "++"));
        assert!(matches("^(?:a+)+$", "aa"));
    }
}
