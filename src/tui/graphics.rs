//! Asking the terminal whether it draws pictures, and hearing its answer.
//!
//! The question is kitty's graphics protocol's own: a query for a picture
//! one pixel square, which a terminal that speaks the protocol answers and
//! any other ignores. Nothing waits for the answer. It comes back on the
//! terminal's input, where crossterm reads it as keys, so the keys thread
//! hears it among the reader's keystrokes, drops it, and tells the loop.
//! A terminal that never answers costs nothing, and every key typed ahead
//! of the answer still reaches the loop.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The query, for an image id no picture of `bdi`'s uses, which nothing is
/// drawn under, since `a=q` only asks.
pub(super) const QUERY: &str = "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\";

/// What the terminal's answer says between the escapes around it, up to
/// where it says whether it draws.
const ANSWERED: &str = "Gi=31;";

/// What the answer says where the terminal draws pictures.
const DRAWS: &str = "Gi=31;OK";

/// The longest answer heard. A real one is a few dozen characters, and a
/// longer run of keys is the reader typing.
const LONGEST_ANSWER: usize = 128;

/// What the keys thread makes of one key.
#[derive(Debug, PartialEq)]
pub(super) enum Heard {
    /// Keys the reader pressed.
    Keys(Vec<KeyEvent>),
    /// The terminal's answer, and whether it draws pictures.
    Answered(bool),
}

/// The keys heard so far that may be the start of the terminal's answer.
#[derive(Debug, Default)]
pub(super) struct Answer {
    held: Vec<KeyEvent>,
    said: String,
}

impl Answer {
    /// Whether keys are held back as the start of an answer.
    pub(super) fn holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// What `key` turns out to be, with the keys held back before it.
    pub(super) fn heard(&mut self, key: KeyEvent) -> Option<Heard> {
        if !self.holding() {
            if key == alt('_') {
                self.held.push(key);
                return None;
            }
            return Some(Heard::Keys(vec![key]));
        }
        if key == alt('\\') && self.said.starts_with(ANSWERED) {
            let draws = self.said == DRAWS;
            self.held.clear();
            self.said.clear();
            return Some(Heard::Answered(draws));
        }
        if let Some(said) = typed(key) {
            self.said.push(said);
            let begun = ANSWERED.starts_with(&self.said) || self.said.starts_with(ANSWERED);
            if begun && self.said.len() <= LONGEST_ANSWER {
                self.held.push(key);
                return None;
            }
        }
        let mut keys = self.waited();
        keys.push(key);
        Some(Heard::Keys(keys))
    }

    /// The keys held back, given up on as an answer because nothing came
    /// after them.
    pub(super) fn waited(&mut self) -> Vec<KeyEvent> {
        self.said.clear();
        std::mem::take(&mut self.held)
    }
}

/// `c` pressed with Alt, as crossterm reads an escape before it.
fn alt(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT)
}

/// The character `key` types, where it types one with no modifier but
/// Shift.
fn typed(key: KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(c) if (key.modifiers - KeyModifiers::SHIFT).is_empty() => Some(c),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys crossterm reads `text` as, an escape reading as Alt on the
    /// character after it.
    fn read_as_keys(text: &str) -> Vec<KeyEvent> {
        let mut keys = Vec::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            keys.push(match c {
                '\x1b' => alt(chars.next().expect("an escape is followed")),
                c if c.is_ascii_uppercase() => KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT),
                c => KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            });
        }
        keys
    }

    /// Everything `keys` are heard as, keys run together, with whatever is
    /// still held back given up on at the end.
    fn heard(keys: Vec<KeyEvent>) -> (Vec<KeyEvent>, Vec<bool>) {
        let mut answer = Answer::default();
        let mut pressed = Vec::new();
        let mut answered = Vec::new();
        for key in keys {
            match answer.heard(key) {
                Some(Heard::Keys(keys)) => pressed.extend(keys),
                Some(Heard::Answered(draws)) => answered.push(draws),
                None => {}
            }
        }
        pressed.extend(answer.waited());
        (pressed, answered)
    }

    /// The terminal's answer among keys typed before and after it is taken
    /// out, and every key around it reaches the loop.
    #[test]
    fn an_answer_among_keys_says_the_terminal_draws_and_leaves_the_keys() {
        let keys = read_as_keys("jj\x1b_Gi=31;OK\x1b\\k");
        assert_eq!(heard(keys), (read_as_keys("jjk"), vec![true]));
    }

    /// A terminal that knows the protocol but cannot draw says so with an
    /// error, which says it does not draw.
    #[test]
    fn an_error_for_an_answer_says_the_terminal_does_not_draw() {
        let keys = read_as_keys("\x1b_Gi=31;EINVAL:Zero width/height not allowed\x1b\\");
        assert_eq!(heard(keys), (Vec::new(), vec![false]));
    }

    /// Keys that only start the way an answer starts are the reader's, and
    /// reach the loop in the order they were pressed.
    #[test]
    fn keys_that_only_begin_like_an_answer_are_the_readers() {
        for typed in ["\x1b_j", "\x1b_Gj", "\x1b_Gi=3x", "\x1b_\x1b_"] {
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

    /// A terminal that never answers leaves every key as the reader's.
    #[test]
    fn with_no_answer_every_key_is_the_readers() {
        let keys = read_as_keys("q?jk/G");
        assert_eq!(heard(keys.clone()), (keys, Vec::new()));
    }
}
