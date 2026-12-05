//! Asking the terminal whether it draws pictures, and hearing its answer.
//!
//! The question is kitty's graphics protocol's own: a query for a picture
//! one pixel square, which a terminal that speaks the protocol answers and
//! any other ignores. Nothing waits for the answer. It comes back on the
//! terminal's input, where crossterm reads it as keys, so the keys thread
//! hears it among the reader's keystrokes, drops it, and tells the loop.
//! A terminal that never answers costs nothing, and every key typed ahead
//! of the answer still reaches the loop. The terminal's reply to a picture
//! sent it, saying whether it holds the picture, is taken out the same way,
//! and any other reply is dropped, so none reaches the loop as keys.
//!
//! crossterm reads an escape as Alt on the character after it, and as Esc
//! where it is the last of what one read brought. So a reply that reaches
//! `bdi` in two parts can begin or end with Esc and a key of its own, and
//! both are heard as the escape they were.

use std::time::Duration;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The query, for an image id no picture of `bdi`'s uses, which nothing is
/// drawn under, since `a=q` only asks.
pub(super) const QUERY: &str = "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\";

/// How long keys that may begin a reply are held back for the rest of it.
/// A terminal's own escape timeout makes the same trade, and it is well
/// inside the time between two keystrokes.
pub(super) const REPLY_PATIENCE: Duration = Duration::from_millis(50);

/// What every reply to the protocol says first.
const OPENS: &str = "\x1b_G";

/// What every reply to the protocol says last.
const CLOSES: &str = "\x1b\\";

/// The image id the query asks under, which its answer names.
const ASKED: u32 = 31;

/// What a reply says where the terminal did what it was asked.
const DONE: &str = "OK";

/// The longest reply heard. A real one is a few dozen characters, or a
/// few hundred where an error says why at length, and a longer run of keys
/// is the reader typing.
const LONGEST_REPLY: usize = 512;

/// What the keys thread makes of one key.
#[derive(Debug, PartialEq)]
pub(super) enum Heard {
    /// Keys the reader pressed.
    Keys(Vec<KeyEvent>),
    /// The terminal's answer, and whether it draws pictures.
    Answered(bool),
    /// The terminal's reply to the picture sent it under an id, and whether
    /// it holds the picture.
    Holds(u32, bool),
}

/// The keys heard so far that may be the start of a reply to the
/// protocol.
#[derive(Debug, Default)]
pub(super) struct Answer {
    held: Vec<KeyEvent>,
    said: String,
}

impl Answer {
    /// Whether keys are held back as the start of a reply.
    pub(super) fn holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// What `key` turns out to be, with the keys held back before it.
    pub(super) fn heard(&mut self, key: KeyEvent) -> Option<Heard> {
        let Some(text) = typed(key) else {
            let mut keys = self.waited();
            keys.push(key);
            return Some(Heard::Keys(keys));
        };
        self.held.push(key);
        self.said.push_str(&text);
        let said = self.said.as_str();
        if said.len() > OPENS.len() && said.starts_with(OPENS) && said.ends_with(CLOSES) {
            let replied = replied(said);
            self.waited();
            return replied;
        }
        if begins_a_reply(said) {
            return None;
        }
        Some(Heard::Keys(self.given_up()))
    }

    /// The keys held back that cannot be part of a reply, taken from the
    /// front, leaving held any after them that may begin one.
    fn given_up(&mut self) -> Vec<KeyEvent> {
        let mut given = Vec::new();
        while !self.held.is_empty() {
            given.push(self.held.remove(0));
            self.said = self.held.iter().filter_map(|key| typed(*key)).collect();
            if begins_a_reply(&self.said) {
                break;
            }
        }
        given
    }

    /// The keys held back, given up on as a reply because nothing came
    /// after them.
    pub(super) fn waited(&mut self) -> Vec<KeyEvent> {
        self.said.clear();
        std::mem::take(&mut self.held)
    }
}

/// Whether `said` is the start of a reply, unfinished: an escape, then an
/// underscore and a `G`, then no escape until the last character, and no
/// longer than a reply is.
fn begins_a_reply(said: &str) -> bool {
    let Some(body) = said.strip_prefix(OPENS) else {
        return OPENS.starts_with(said);
    };
    let escaped_last = body.find('\x1b').is_none_or(|at| at + 1 == body.len());
    escaped_last && said.len() <= LONGEST_REPLY
}

/// What the reply `said` tells, where it names the image it is about.
fn replied(said: &str) -> Option<Heard> {
    let body = said.strip_prefix(OPENS)?.strip_suffix(CLOSES)?;
    let (keys, message) = body.split_once(';')?;
    let id: u32 = keys
        .split(',')
        .find_map(|key| key.strip_prefix("i="))?
        .parse()
        .ok()?;
    let done = message == DONE;
    Some(if id == ASKED {
        Heard::Answered(done)
    } else {
        Heard::Holds(id, done)
    })
}

/// What the terminal sent for `key`, where it is a character with no
/// modifier but Shift, a character with Alt, or Esc.
fn typed(key: KeyEvent) -> Option<String> {
    let modifiers = key.modifiers - KeyModifiers::SHIFT;
    match key.code {
        KeyCode::Char(c) if modifiers.is_empty() => Some(c.to_string()),
        KeyCode::Char(c) if modifiers == KeyModifiers::ALT => Some(format!("\x1b{c}")),
        KeyCode::Esc if modifiers.is_empty() => Some("\x1b".to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Esc, as crossterm reads an escape with nothing after it.
    const ESC: KeyEvent = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

    /// `c` pressed with Alt, as crossterm reads an escape before it.
    fn alt(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT)
    }

    /// The keys crossterm reads `text` as, an escape reading as Alt on the
    /// character after it, and as Esc where nothing comes after it.
    fn read_as_keys(text: &str) -> Vec<KeyEvent> {
        let mut keys = Vec::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            keys.push(match c {
                '\x1b' => chars.next().map_or(ESC, alt),
                c if c.is_ascii_uppercase() => KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT),
                c => KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            });
        }
        keys
    }

    /// Everything `keys` are heard as, keys run together, with whatever is
    /// still held back given up on at the end, and what else is heard.
    fn heard(keys: Vec<KeyEvent>) -> (Vec<KeyEvent>, Vec<Heard>) {
        let mut answer = Answer::default();
        let mut pressed = Vec::new();
        let mut replies = Vec::new();
        for key in keys {
            match answer.heard(key) {
                Some(Heard::Keys(keys)) => pressed.extend(keys),
                Some(reply) => replies.push(reply),
                None => {}
            }
        }
        pressed.extend(answer.waited());
        (pressed, replies)
    }

    /// The terminal's answer among keys typed before and after it is taken
    /// out, and every key around it reaches the loop.
    #[test]
    fn an_answer_among_keys_says_the_terminal_draws_and_leaves_the_keys() {
        let keys = read_as_keys("jj\x1b_Gi=31;OK\x1b\\k");
        assert_eq!(
            heard(keys),
            (read_as_keys("jjk"), vec![Heard::Answered(true)])
        );
    }

    /// A terminal that knows the protocol but cannot draw says so with an
    /// error, which says it does not draw.
    #[test]
    fn an_error_for_an_answer_says_the_terminal_does_not_draw() {
        let keys = read_as_keys("\x1b_Gi=31;EINVAL:Zero width/height not allowed\x1b\\");
        assert_eq!(heard(keys), (Vec::new(), vec![Heard::Answered(false)]));
    }

    /// The terminal's reply to a picture sent it says whether it holds the
    /// picture, under the id it was sent under, and leaves the keys around
    /// it.
    #[test]
    fn a_reply_about_a_picture_says_whether_the_terminal_holds_it() {
        let keys = read_as_keys("j\x1b_Gi=12386305;OK\x1b\\k");
        assert_eq!(
            heard(keys),
            (read_as_keys("jk"), vec![Heard::Holds(12_386_305, true)])
        );
        let keys = read_as_keys("j\x1b_Gi=12386305;EBADPNG:Failed to decode PNG\x1b\\k");
        assert_eq!(
            heard(keys),
            (read_as_keys("jk"), vec![Heard::Holds(12_386_305, false)])
        );
        let why = "a decoder's word on what is wrong ".repeat(6);
        let keys = read_as_keys(&format!("j\x1b_Gi=12386305;EINVAL:{why}\x1b\\k"));
        assert_eq!(
            heard(keys),
            (read_as_keys("jk"), vec![Heard::Holds(12_386_305, false)]),
            "an error that says why at length"
        );
    }

    /// A reply that names no picture says nothing `bdi` can use, and
    /// reaches the loop as nothing at all.
    #[test]
    fn a_reply_naming_no_picture_is_dropped() {
        for reply in ["\x1b_G;EINVAL:Unknown action\x1b\\", "\x1b_Gi=x;OK\x1b\\"] {
            let keys = read_as_keys(&format!("j{reply}k"));
            assert_eq!(heard(keys), (read_as_keys("jk"), Vec::new()), "{reply:?}");
        }
    }

    /// Keys that only start the way a reply starts are the reader's, and
    /// reach the loop in the order they were pressed.
    #[test]
    fn keys_that_only_begin_like_a_reply_are_the_readers() {
        for typed in ["\x1b_j", "\x1b_Gi=3x\x1bj", "\x1b_\x1b_"] {
            let keys = read_as_keys(typed);
            assert_eq!(heard(keys.clone()), (keys, Vec::new()), "{typed:?}");
        }
    }

    /// Alt and an underscore with nothing after it is a key the reader
    /// pressed, which reaches the loop once nothing follows it.
    #[test]
    fn the_start_of_an_answer_with_nothing_after_it_is_given_up_on() {
        let mut answer = Answer::default();
        assert_eq!(answer.heard(alt('_')), None);
        assert!(answer.holding());
        assert_eq!(answer.waited(), vec![alt('_')]);
        assert!(!answer.holding());
    }

    /// An answer read in two parts is heard as the answer wherever it was
    /// split, even where crossterm read an escape ending the first part as
    /// Esc and the character after it as a key of its own.
    #[test]
    fn an_answer_read_in_two_parts_is_still_the_answer() {
        for (first, rest) in [
            ("j\x1b", "_Gi=31;OK\x1b\\k"),
            ("j\x1b_Gi=3", "1;OK\x1b\\k"),
            ("j\x1b_Gi=31;OK\x1b", "\\k"),
        ] {
            let mut keys = read_as_keys(first);
            keys.extend(read_as_keys(rest));
            assert_eq!(
                heard(keys),
                (read_as_keys("jk"), vec![Heard::Answered(true)]),
                "{first:?} then {rest:?}"
            );
        }
    }

    /// Esc that the reader pressed is theirs, whether nothing follows it or
    /// a key that no reply starts with.
    #[test]
    fn esc_the_reader_pressed_is_theirs() {
        let mut answer = Answer::default();
        assert_eq!(answer.heard(ESC), None);
        assert_eq!(answer.waited(), vec![ESC]);

        let pressed = vec![ESC, KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE)];
        assert_eq!(heard(pressed.clone()), (pressed, Vec::new()));
    }

    /// Esc the reader pressed just before a reply arrives is theirs, and
    /// the reply after it is still heard as the reply.
    #[test]
    fn a_reply_just_after_esc_is_still_the_reply() {
        let mut keys = vec![ESC];
        keys.extend(read_as_keys("\x1b_Gi=12386305;OK\x1b\\k"));
        let mut pressed = vec![ESC];
        pressed.extend(read_as_keys("k"));
        assert_eq!(heard(keys), (pressed, vec![Heard::Holds(12_386_305, true)]));
    }

    /// A terminal that never answers leaves every key as the reader's.
    #[test]
    fn with_no_answer_every_key_is_the_readers() {
        let keys = read_as_keys("q?jk/G");
        assert_eq!(heard(keys.clone()), (keys, Vec::new()));
    }
}
