//! Every key `bdi` answers, and the word for it a reader sees.
//!
//! The mapping and the row at the foot are one table read two ways, so a key is written down once and nothing on
//! screen can disagree with what pressing it does. Pure: no terminal, no
//! channel, nothing of the loop that reads the keystroke.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::view::{Action, Edit, Motion, Typing};

/// One key a reader can press, and the word for it they can read.
///
/// `control` is matched exactly: `c` and `^C` are two keys, and a letter
/// bound on its own does not answer for the control key over it. Any other
/// modifier held is ignored, which is what the arrows and the letters have
/// always done.
pub(super) struct Key {
    pub(super) code: KeyCode,
    pub(super) control: bool,
    pub(super) named: &'static str,
}

const fn alone(code: KeyCode, named: &'static str) -> Key {
    Key {
        code,
        control: false,
        named,
    }
}

const fn ctrl(code: char, named: &'static str) -> Key {
    Key {
        code: KeyCode::Char(code),
        control: true,
        named,
    }
}

/// One thing the view does: the keys that ask for it, and what to call it.
pub(super) struct Binding {
    pub(super) keys: &'static [Key],
    pub(super) action: Action,
    /// Its word in the row at the foot, for the few that earn a permanent
    /// line there.
    pub(super) hint: Option<&'static str>,
}

/// Every binding there is.
///
/// `^C` is an alias for `q`: raw mode swallows it, and the
/// key everyone reaches for must not be inert.
pub(super) const BINDINGS: &[Binding] = &[
    Binding {
        keys: &[alone(KeyCode::Char(' '), "Space")],
        action: Action::ToggleFold,
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Char('a'), "a")],
        action: Action::ToggleFilter,
        hint: Some("all"),
    },
    Binding {
        keys: &[alone(KeyCode::Char('?'), "?")],
        action: Action::ShowBindings,
        hint: Some("keys"),
    },
    Binding {
        keys: &[alone(KeyCode::Char('F'), "F")],
        action: Action::FocusForest,
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Char('/'), "/")],
        action: Action::Search,
        hint: Some("find"),
    },
    Binding {
        keys: &[alone(KeyCode::Char('n'), "n"), ctrl('g', "^G")],
        action: Action::NextMatch,
        // No permanent word at the foot. It would cost a column on every
        // screen for a key that means nothing until a search has been made,
        // and `/ find` is already there saying searching exists.
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Char('N'), "N"), ctrl('t', "^T")],
        action: Action::PreviousMatch,
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Char('q'), "q"), ctrl('c', "^C")],
        action: Action::Quit,
        hint: Some("quit"),
    },
    Binding {
        keys: &[alone(KeyCode::Char('e'), "e")],
        action: Action::ExpandSubtree,
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Char('E'), "E")],
        action: Action::ExpandForest,
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Char('c'), "c")],
        action: Action::CollapseSubtree,
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Char('C'), "C")],
        action: Action::CollapseForest,
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Char('d'), "d")],
        action: Action::RestoreSubtree,
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Char('D'), "D")],
        action: Action::RestoreDefault,
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Down, "Down"), alone(KeyCode::Char('j'), "j")],
        action: Action::Move(Motion::NextRow),
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Up, "Up"), alone(KeyCode::Char('k'), "k")],
        action: Action::Move(Motion::PreviousRow),
        hint: None,
    },
    Binding {
        keys: &[
            alone(KeyCode::Right, "Right"),
            alone(KeyCode::Char('l'), "l"),
        ],
        action: Action::ExpandOrChild,
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Left, "Left"), alone(KeyCode::Char('h'), "h")],
        action: Action::CollapseOrParent,
        hint: None,
    },
    Binding {
        keys: &[ctrl('d', "^D"), alone(KeyCode::PageDown, "PgDn")],
        action: Action::Move(Motion::HalfScreenDown),
        hint: None,
    },
    Binding {
        keys: &[ctrl('u', "^U"), alone(KeyCode::PageUp, "PgUp")],
        action: Action::Move(Motion::HalfScreenUp),
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::Home, "Home"), alone(KeyCode::Char('g'), "g")],
        action: Action::Move(Motion::FirstRow),
        hint: None,
    },
    Binding {
        keys: &[alone(KeyCode::End, "End"), alone(KeyCode::Char('G'), "G")],
        action: Action::Move(Motion::LastRow),
        hint: None,
    },
];

/// The action a key asks for, or nothing where it is bound to none.
pub(super) fn action(key: KeyEvent) -> Option<Action> {
    BINDINGS
        .iter()
        .find(|binding| answers(binding.keys, key))
        .map(|binding| binding.action)
}

/// Whether `key` is one of `keys`.
fn answers(keys: &[Key], key: KeyEvent) -> bool {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    keys.iter()
        .any(|bound| bound.code == key.code && bound.control == control)
}

/// One thing the search prompt does: the keys that ask for it, and what to
/// call it.
pub(super) struct AtThePrompt {
    pub(super) keys: &'static [Key],
    pub(super) typing: Typing,
}

/// Every key the search prompt takes but the characters of the query.
///
/// A table of its own beside `BINDINGS` rather than more rows in it, because
/// these keys mean something else once the prompt is down: Enter shows a
/// bead, `^U` moves half a screen.
///
/// The editing keys are readline's, which is what a reader has pressed at
/// every shell prompt. `^B` and `^F` are left out because the arrows are what
/// a reader reaches for, and `^D` because it is half a screen here and the end
/// of input in a shell. Nothing is taken that searching has: `^G` and `^T`
/// are the table's.
pub(super) const AT_THE_PROMPT: &[AtThePrompt] = &[
    AtThePrompt {
        keys: &[alone(KeyCode::Enter, "Enter")],
        typing: Typing::Sought,
    },
    AtThePrompt {
        keys: &[alone(KeyCode::Esc, "Esc")],
        typing: Typing::Abandoned,
    },
    AtThePrompt {
        keys: &[alone(KeyCode::Left, "Left")],
        typing: Typing::Edit(Edit::Back),
    },
    AtThePrompt {
        keys: &[alone(KeyCode::Right, "Right")],
        typing: Typing::Edit(Edit::Forward),
    },
    AtThePrompt {
        keys: &[alone(KeyCode::Home, "Home"), ctrl('a', "^A")],
        typing: Typing::Edit(Edit::Start),
    },
    AtThePrompt {
        keys: &[alone(KeyCode::End, "End"), ctrl('e', "^E")],
        typing: Typing::Edit(Edit::End),
    },
    AtThePrompt {
        keys: &[alone(KeyCode::Backspace, "BkSp")],
        typing: Typing::Edit(Edit::RubOut),
    },
    AtThePrompt {
        keys: &[alone(KeyCode::Delete, "Delete")],
        typing: Typing::Edit(Edit::Delete),
    },
    AtThePrompt {
        keys: &[ctrl('w', "^W")],
        typing: Typing::Edit(Edit::RubOutWord),
    },
    AtThePrompt {
        keys: &[ctrl('u', "^U")],
        typing: Typing::Edit(Edit::RubOutToStart),
    },
    AtThePrompt {
        keys: &[ctrl('k', "^K")],
        typing: Typing::Edit(Edit::DeleteToEnd),
    },
];

/// What a keystroke does to the search prompt, or nothing where the prompt
/// has no use for it.
///
/// Any other character is a character of the query, so a row per letter
/// would be a key bindings screen nobody could read.
///
/// Of the rest of the keys held with control, `^G` and `^T` step through the
/// matches, since `n` and `N` are letters of the query here, and nothing else
/// is the prompt's — which is what leaves `^C` to the table: raw mode
/// swallows it, and the key everyone reaches for to get out of a program must
/// not be inert because a prompt is up.
pub(super) fn typing(key: KeyEvent) -> Option<Typing> {
    if let Some(row) = AT_THE_PROMPT.iter().find(|row| answers(row.keys, key)) {
        return Some(row.typing);
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match action(key) {
            Some(Action::NextMatch) => Some(Typing::NextMatch),
            Some(Action::PreviousMatch) => Some(Typing::PreviousMatch),
            _ => None,
        };
    }
    match key.code {
        KeyCode::Char(glyph) => Some(Typing::Edit(Edit::Character(glyph))),
        _ => None,
    }
}

/// The row at the foot: the handful of bindings worth a permanent line,
/// each named by the first key that reaches it.
///
/// Naming a key costs more columns than a glyph did, and a row that outgrew a
/// forty-column terminal would lose its last words — which is `q quit`. So the
/// row keeps the keys a reader reaches for and leaves the rest to `?`, which
/// is the one it gains.
///
/// Four is what forty columns holds, so a key joining the row puts one out.
/// `Enter` went for `/`: pressing Enter on the thing under the cursor is what
/// a reader of any list does anyway, and pressing it here shows them what it
/// does. Nothing tells them `bdi` can be searched at all, so `/` is a key
/// they would otherwise never reach for — which is the same argument that
/// keeps `a` here.
pub(super) fn key_row() -> String {
    BINDINGS
        .iter()
        .filter_map(|binding| {
            let word = binding.hint?;
            Some(format!("{} {word}", binding.keys.first()?.named))
        })
        .collect::<Vec<_>>()
        .join("   ")
}

/// The forest's row, and every shorter form of it, fullest first.
///
/// While the forest is focused the row offers the key that puts it back,
/// ahead of the rest. A row with no room for it is the row the forest always
/// has.
pub(super) fn forest_key_rows(focused: bool) -> Vec<String> {
    let row = key_row();
    let whole = first_key_for(Action::FocusForest)
        .filter(|_| focused)
        .map(|named| format!("{named} whole forest   {row}"));
    whole.into_iter().chain([row]).collect()
}

/// The name of the first key that reaches `action`.
fn first_key_for(action: Action) -> Option<&'static str> {
    Some(
        BINDINGS
            .iter()
            .find(|binding| binding.action == action)?
            .keys
            .first()?
            .named,
    )
}

#[cfg(test)]
pub(super) mod tests {
    //! The table's own tests, and the two helpers that name a keystroke.
    //!
    //! `key` and `control` build a `KeyEvent`, which is this module's
    //! vocabulary, so they live here and the loop tests in `tui/mod.rs`
    //! import them — the direction `tui/mod.rs` already depends in. What is
    //! shared is the naming of a keystroke; what a test then asserts about it
    //! stays with the test.

    use super::*;

    pub(in crate::tui) fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    pub(in crate::tui) fn control(code: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(code), KeyModifiers::CONTROL)
    }

    /// Every action there is.
    ///
    /// The match is what makes it every one rather than every one anybody
    /// remembered: an action or a motion added to the enums makes it
    /// non-exhaustive, and the compiler names this function until the list
    /// above it has grown too.
    fn every_action() -> Vec<Action> {
        let every = vec![
            Action::Move(Motion::PreviousRow),
            Action::Move(Motion::NextRow),
            Action::Move(Motion::HalfScreenUp),
            Action::Move(Motion::HalfScreenDown),
            Action::Move(Motion::FirstRow),
            Action::Move(Motion::LastRow),
            Action::CollapseOrParent,
            Action::ExpandOrChild,
            Action::ToggleFold,
            Action::ExpandSubtree,
            Action::CollapseSubtree,
            Action::RestoreSubtree,
            Action::ExpandForest,
            Action::CollapseForest,
            Action::RestoreDefault,
            Action::ToggleFilter,
            Action::FocusForest,
            Action::ShowBindings,
            Action::Search,
            Action::NextMatch,
            Action::PreviousMatch,
            Action::Quit,
        ];

        for action in &every {
            match action {
                Action::Move(motion) => match motion {
                    Motion::PreviousRow
                    | Motion::NextRow
                    | Motion::HalfScreenUp
                    | Motion::HalfScreenDown
                    | Motion::FirstRow
                    | Motion::LastRow => (),
                },
                Action::CollapseOrParent
                | Action::ExpandOrChild
                | Action::ToggleFold
                | Action::ExpandSubtree
                | Action::CollapseSubtree
                | Action::RestoreSubtree
                | Action::ExpandForest
                | Action::CollapseForest
                | Action::RestoreDefault
                | Action::ToggleFilter
                | Action::FocusForest
                | Action::ShowBindings
                | Action::Search
                | Action::NextMatch
                | Action::PreviousMatch
                | Action::Quit => (),
            }
        }

        every
    }

    /// An action no key reaches is one nobody can ask for, and it would have
    /// no line in the key bindings view either.
    ///
    /// `Forest::apply` already fails the build on an action added to the enum
    /// and matched nowhere. This is the other half: one that compiles
    /// everywhere and is still unreachable.
    #[test]
    fn every_action_has_a_key_that_asks_for_it() {
        for action in every_action() {
            assert!(
                BINDINGS.iter().any(|binding| binding.action == action),
                "{action:?} is bound to no key"
            );
        }
    }

    /// A reader who cannot tell what `⏎` is cannot press it, so a key is named
    /// with the characters on a keyboard.
    #[test]
    fn no_key_is_named_with_anything_a_keyboard_does_not_carry() {
        for binding in BINDINGS {
            for bound in binding.keys {
                assert!(!bound.named.is_empty(), "a key with no name");
                assert!(
                    bound
                        .named
                        .chars()
                        .all(|glyph| glyph.is_ascii_graphic() || glyph == ' '),
                    "{:?} is not a name anyone can press",
                    bound.named
                );
            }
        }
    }

    /// The forest's row is cut from its own end, so one that outgrew the
    /// narrowest screen anyone uses would lose `q quit` — which is what a
    /// reader who cannot get out is looking for. Expanding and collapsing the
    /// whole forest and restoring the default are named in `?` alone for
    /// exactly that reason.
    #[test]
    fn the_forests_row_fits_forty_columns() {
        let row = key_row();

        assert!(
            row.chars().count() <= 40,
            "{} columns: {row:?}",
            row.chars().count()
        );
    }

    /// The key that puts a focused forest back is offered while there is a
    /// forest to put back, and a row with no room for it is the row there
    /// always was.
    #[test]
    fn the_forests_row_offers_the_whole_forest_only_while_it_is_focused() {
        assert_eq!(forest_key_rows(false), vec![key_row()]);
        assert_eq!(
            forest_key_rows(true),
            vec![format!("F whole forest   {}", key_row()), key_row()]
        );
    }

    /// A binding added as a match arm rather than to the table would answer a
    /// key the view never mentions. Nothing is left that could do that.
    #[test]
    fn the_mapping_answers_no_key_the_table_does_not_name() {
        let named: Vec<&Key> = BINDINGS.iter().flat_map(|binding| binding.keys).collect();
        let swept = (' '..='~')
            .flat_map(|glyph| [key(KeyCode::Char(glyph)), control(glyph)])
            .chain([
                key(KeyCode::Up),
                key(KeyCode::Down),
                key(KeyCode::Left),
                key(KeyCode::Right),
                key(KeyCode::Enter),
                key(KeyCode::Tab),
                key(KeyCode::BackTab),
                key(KeyCode::Esc),
                key(KeyCode::Backspace),
                key(KeyCode::Home),
                key(KeyCode::End),
                key(KeyCode::PageUp),
                key(KeyCode::PageDown),
            ]);

        for pressed in swept {
            let control = pressed.modifiers.contains(KeyModifiers::CONTROL);
            let expected = named
                .iter()
                .any(|bound| bound.code == pressed.code && bound.control == control);
            assert_eq!(
                action(pressed).is_some(),
                expected,
                "the table and the mapping disagree about {pressed:?}"
            );
        }
    }

    #[test]
    fn every_binding_reaches_the_action_it_names() {
        let bound = [
            (key(KeyCode::Char('j')), Action::Move(Motion::NextRow)),
            (key(KeyCode::Down), Action::Move(Motion::NextRow)),
            (key(KeyCode::Char('k')), Action::Move(Motion::PreviousRow)),
            (key(KeyCode::Up), Action::Move(Motion::PreviousRow)),
            (key(KeyCode::Char('h')), Action::CollapseOrParent),
            (key(KeyCode::Left), Action::CollapseOrParent),
            (key(KeyCode::Char('l')), Action::ExpandOrChild),
            (key(KeyCode::Right), Action::ExpandOrChild),
            (key(KeyCode::Char('g')), Action::Move(Motion::FirstRow)),
            (key(KeyCode::Home), Action::Move(Motion::FirstRow)),
            (key(KeyCode::Char('G')), Action::Move(Motion::LastRow)),
            (key(KeyCode::End), Action::Move(Motion::LastRow)),
            (control('d'), Action::Move(Motion::HalfScreenDown)),
            (control('u'), Action::Move(Motion::HalfScreenUp)),
            (key(KeyCode::PageDown), Action::Move(Motion::HalfScreenDown)),
            (key(KeyCode::PageUp), Action::Move(Motion::HalfScreenUp)),
            (key(KeyCode::Char(' ')), Action::ToggleFold),
            (key(KeyCode::Char('a')), Action::ToggleFilter),
            (key(KeyCode::Char('F')), Action::FocusForest),
            (key(KeyCode::Char('/')), Action::Search),
            (key(KeyCode::Char('n')), Action::NextMatch),
            // `N` is here because nothing presses it. `n` is pressed by a
            // screen test that reads the bead and the count it lands on, so
            // its wiring is asserted by what it does; `N` is reached from no
            // test at all, and `every_action_has_a_key_that_asks_for_it` is
            // reachability rather than direction — satisfied by any bijection
            // over the actions. So this line is where `N`'s wiring is pinned
            // or it is pinned nowhere.
            (key(KeyCode::Char('N')), Action::PreviousMatch),
            (key(KeyCode::Char('?')), Action::ShowBindings),
            (key(KeyCode::Char('e')), Action::ExpandSubtree),
            (key(KeyCode::Char('E')), Action::ExpandForest),
            (key(KeyCode::Char('c')), Action::CollapseSubtree),
            (key(KeyCode::Char('C')), Action::CollapseForest),
            (key(KeyCode::Char('d')), Action::RestoreSubtree),
            (key(KeyCode::Char('D')), Action::RestoreDefault),
            (key(KeyCode::Char('q')), Action::Quit),
            (control('c'), Action::Quit),
        ];

        for (pressed, expected) in bound {
            assert_eq!(action(pressed), Some(expected), "for {pressed:?}");
        }
    }

    /// The prompt takes the keys, because a reader typing an id into it is
    /// pressing letters that mean something else everywhere on this screen.
    #[test]
    fn every_key_of_an_id_is_a_character_of_it_while_the_prompt_is_up() {
        for glyph in ('!'..='~').chain([' ']) {
            assert_eq!(
                typing(key(KeyCode::Char(glyph))),
                Some(Typing::Edit(Edit::Character(glyph))),
                "{glyph:?} is not a character of an id"
            );
        }
    }

    /// Every key the prompt takes but a character of the query, each written
    /// out rather than read off the table, so a row wired to the wrong edit
    /// fails here. `^U` is half a screen up in the forest and deletes to the
    /// start here, which is what a shell reader expects of it.
    #[test]
    fn the_prompt_answers_the_keys_that_edit_a_line() {
        let taken = [
            (key(KeyCode::Enter), Typing::Sought),
            (key(KeyCode::Esc), Typing::Abandoned),
            (key(KeyCode::Left), Typing::Edit(Edit::Back)),
            (key(KeyCode::Right), Typing::Edit(Edit::Forward)),
            (key(KeyCode::Home), Typing::Edit(Edit::Start)),
            (control('a'), Typing::Edit(Edit::Start)),
            (key(KeyCode::End), Typing::Edit(Edit::End)),
            (control('e'), Typing::Edit(Edit::End)),
            (key(KeyCode::Backspace), Typing::Edit(Edit::RubOut)),
            (key(KeyCode::Delete), Typing::Edit(Edit::Delete)),
            (control('w'), Typing::Edit(Edit::RubOutWord)),
            (control('u'), Typing::Edit(Edit::RubOutToStart)),
            (control('k'), Typing::Edit(Edit::DeleteToEnd)),
        ];

        for (pressed, expected) in taken {
            assert_eq!(typing(pressed), Some(expected), "for {pressed:?}");
        }
        assert_eq!(
            AT_THE_PROMPT
                .iter()
                .map(|row| row.keys.len())
                .sum::<usize>(),
            taken.len(),
            "a key in the table that no line above presses"
        );
    }

    /// And the ones it leaves: a motion is not typing, and `^C` leaves `bdi`
    /// from the prompt as it does from everywhere else, because raw mode
    /// swallows it and the table's alias is the whole of what answers it.
    #[test]
    fn the_prompt_leaves_the_motions_and_control_c_alone() {
        assert_eq!(typing(key(KeyCode::Up)), None, "a motion is not typing");
        assert_eq!(typing(control('d')), None, "^D is not the prompt's");

        assert_eq!(typing(control('c')), None, "^C is not a character of an id");
        assert_eq!(action(control('c')), Some(Action::Quit));
    }

    /// `^G` and `^T` step through the matches for what has been typed so
    /// far, as they do in vim, since `n` and `N` are letters of it here.
    #[test]
    fn the_prompt_steps_through_the_matches_on_control_g_and_control_t() {
        assert_eq!(typing(control('g')), Some(Typing::NextMatch));
        assert_eq!(typing(control('t')), Some(Typing::PreviousMatch));
    }

    #[test]
    fn a_key_bound_to_nothing_asks_for_nothing() {
        for pressed in [key(KeyCode::Char('b')), control('z')] {
            assert_eq!(action(pressed), None, "for {pressed:?}");
        }
    }

    /// A letter bound on its own and under control is two keys, and the
    /// control one does not answer for the letter.
    #[test]
    fn a_control_key_does_not_answer_for_the_letter_under_it() {
        assert_ne!(action(control('c')), action(key(KeyCode::Char('c'))));
        assert_ne!(action(control('d')), action(key(KeyCode::Char('d'))));
    }
}
