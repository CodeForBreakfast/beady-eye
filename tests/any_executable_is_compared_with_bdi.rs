//! Whether an executable writes and draws what `bdi` does, on the invented
//! dataset.
//!
//! The tests of a named executable are ignored, and are run with
//!
//!     BDI_COMPARED=<path> cargo test --release \
//!       --test any_executable_is_compared_with_bdi -- --ignored
//!
//! The rest hold `bdi` against itself at the smallest size, which is what
//! says that a difference is the executable's and not the comparison's.
//! `docs/compared-with-bdi.md` says what a pass is worth.

mod compared;
// This needs only some of what the dataset offers.
#[allow(dead_code)]
mod invented;
mod terminal;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use compared::tree::{SideBySide, Step};
use compared::{json, Dataset};
use invented::Size;
use terminal::screen::Screen;
use Step::{Focused, Key, Resized, Typed};

const COMPARED: &str = "BDI_COMPARED";

const UP: &str = "\x1b[A";
const DOWN: &str = "\x1b[B";
const RIGHT: &str = "\x1b[C";
const LEFT: &str = "\x1b[D";
const HOME: &str = "\x1b[H";
const END: &str = "\x1b[F";
const PAGE_UP: &str = "\x1b[5~";
const PAGE_DOWN: &str = "\x1b[6~";
const DELETE: &str = "\x1b[3~";
const BACKSPACE: &str = "\x7f";
const ESCAPE: &str = "\x1b";
const ENTER: &str = "\r";
const CONTROL_A: &str = "\x01";
const CONTROL_C: &str = "\x03";
const CONTROL_D: &str = "\x04";
const CONTROL_E: &str = "\x05";
const CONTROL_G: &str = "\x07";
const CONTROL_K: &str = "\x0b";
const CONTROL_T: &str = "\x14";
const CONTROL_U: &str = "\x15";
const CONTROL_W: &str = "\x17";

const AN_ORDINARY_SIZE: Step = Resized(50, 160);

const MOVING: &[Step] = &[
    AN_ORDINARY_SIZE,
    Key("j"),
    Key(DOWN),
    Key("j"),
    Key("k"),
    Key(UP),
    Key(CONTROL_D),
    Key(CONTROL_U),
    Key(PAGE_DOWN),
    Key(PAGE_UP),
    Key("G"),
    Key("k"),
    Key(HOME),
    Key(END),
    Key("g"),
];

const FOLDING: &[Step] = &[
    AN_ORDINARY_SIZE,
    // The first project, and then the first tree in it.
    Key("h"),
    Key("l"),
    Key(" "),
    Key(" "),
    Key("l"),
    Key(LEFT),
    Key(RIGHT),
    Key(RIGHT),
    Key("h"),
    Key("e"),
    Key("c"),
    // The next tree is left open, and this one's folds alone are restored.
    Key("j"),
    Key("e"),
    Key("k"),
    Key("d"),
    Key("E"),
    Key("G"),
    Key("C"),
    Key("D"),
    Key("g"),
];

/// From the last row, because a tracker's first trees can all have an agent.
const SHOWING_EVERY_TREE: &[Step] = &[
    AN_ORDINARY_SIZE,
    Key("G"),
    Key("a"),
    Key("k"),
    Key("g"),
    Key(CONTROL_D),
    Key("G"),
    Key("a"),
];

const SEARCHING: &[Step] = &[
    AN_ORDINARY_SIZE,
    Key("/"),
    Typed("anchxor"),
    Key(LEFT),
    Key(LEFT),
    Key(BACKSPACE),
    Key(HOME),
    Typed("q"),
    Key(LEFT),
    Key(DELETE),
    Key(RIGHT),
    Key(END),
    Key(CONTROL_A),
    Key(CONTROL_E),
    // Every way to delete more than a character at once.
    Typed(" lane"),
    Key(CONTROL_W),
    Key(LEFT),
    Key(CONTROL_K),
    Key(CONTROL_U),
    Typed("anchor"),
    Key(ENTER),
    Key("n"),
    Key("n"),
    Key("N"),
    Key(CONTROL_G),
    Key(CONTROL_T),
    // One that is given up, one that finds nothing, and one drawn in wide
    // characters.
    Key("/"),
    Typed("ferry"),
    Key(ESCAPE),
    Key("/"),
    Typed("no such bead"),
    Key(ENTER),
    Key("/"),
    Typed("灯"),
    Key(ENTER),
];

/// This and the next stay on the terminal that the whole forest fits on, for
/// the reason [`Focused`] gives.
const FOCUSING: &[Step] = &[
    Key("/"),
    Typed("Reopen THE old"),
    Key(ENTER),
    Focused(&["j", "j"]),
];

/// On a bead some way down a tree, which is then drawn as the root of its own.
const FOCUSING_DEEPER: &[Step] = &[
    Key("/"),
    Typed("claimed twice"),
    Key(ENTER),
    Focused(&[]),
    Key("j"),
];

const CHANGING_SIZE: &[Step] = &[
    AN_ORDINARY_SIZE,
    Key("G"),
    Resized(24, 80),
    Key("k"),
    Resized(24, 45),
    Resized(7, 80),
    Key("g"),
    Key("j"),
    Resized(40, 230),
    Resized(1, 80),
    AN_ORDINARY_SIZE,
];

const LOOKING_ROUND: &[Step] = &[
    AN_ORDINARY_SIZE,
    Key("G"),
    Key("k"),
    Key("g"),
    Key("h"),
    Key("l"),
    Resized(24, 80),
];

/// Rows enough for the whole tree as it is first drawn.
fn rows_for_all_of(size: Size) -> u16 {
    match size {
        Size::Small => 120,
        Size::Typical => 600,
        Size::Large => 2400,
    }
}

/// Long enough for a debug build to read this much on a busy machine.
fn time_to_read(size: Size) -> Duration {
    Duration::from_secs(match size {
        Size::Small => 30,
        Size::Typical => 60,
        Size::Large => 120,
    })
}

fn bdi() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_bdi"))
}

fn the_executable_named() -> PathBuf {
    let named = std::env::var_os(COMPARED)
        .unwrap_or_else(|| panic!("set {COMPARED} to the executable to compare with bdi"));
    // A link is kept, because an executable can go by the name it is run by.
    let executable = std::path::absolute(&named).expect("the path can be made whole");
    assert!(
        executable.is_file(),
        "{COMPARED} names {named:?}, which is not there"
    );
    executable
}

fn draws_the_same(other: &Path, size: Size, dataset: &Dataset, steps: &[Step], quits: &str) {
    let rows = rows_for_all_of(size);
    let mut both = SideBySide::read(dataset, bdi(), other, rows, time_to_read(size));
    both.walk(steps);
    both.quit(quits);
    dataset.assert_every_call_was_answered();
}

fn prints_the_same(other: &Path, dataset: &Dataset) {
    for arguments in [&["--json"][..], &["--json", "--all"]] {
        json::assert_the_same(dataset, bdi(), other, arguments);
    }
    dataset.assert_every_call_was_answered();
}

fn answers_the_same(other: &Path, size: Size, dataset: &Dataset) {
    prints_the_same(other, dataset);
    draws_the_same(other, size, dataset, LOOKING_ROUND, CONTROL_C);
}

/// The tests of one executable at one size, under whatever attribute each is
/// to carry.
macro_rules! tests_of {
    ($other:expr, $size:expr $(, #[$carried:meta])?) => {
        fn walked(steps: &[Step]) {
            draws_the_same(&$other, $size, &Dataset::written($size), steps, "q");
        }

        #[test]
        $(#[$carried])?
        fn it_prints_the_same_json() {
            prints_the_same(&$other, &Dataset::written($size));
        }

        #[test]
        $(#[$carried])?
        fn it_draws_the_same_while_moving() {
            walked(MOVING);
        }

        #[test]
        $(#[$carried])?
        fn it_draws_the_same_while_folding() {
            walked(FOLDING);
        }

        #[test]
        $(#[$carried])?
        fn it_draws_the_same_while_showing_every_tree() {
            walked(SHOWING_EVERY_TREE);
        }

        #[test]
        $(#[$carried])?
        fn it_draws_the_same_while_searching() {
            walked(SEARCHING);
        }

        #[test]
        $(#[$carried])?
        fn it_draws_the_same_while_focused_on_one_bead() {
            walked(FOCUSING);
        }

        #[test]
        $(#[$carried])?
        fn it_draws_the_same_while_focused_further_down_a_tree() {
            walked(FOCUSING_DEEPER);
        }

        #[test]
        $(#[$carried])?
        fn it_draws_the_same_on_a_terminal_that_changes_size() {
            walked(CHANGING_SIZE);
        }

        #[test]
        $(#[$carried])?
        fn it_answers_the_same_without_one_tracker() {
            let dataset = Dataset::written($size);
            dataset.has_no_tracker_for(dataset.projects().last().expect("a project"));
            answers_the_same(&$other, $size, &dataset);
        }

        #[test]
        $(#[$carried])?
        fn it_answers_the_same_without_one_session_of_herdr() {
            let dataset = Dataset::written($size);
            dataset.has_no_session("harbour");
            answers_the_same(&$other, $size, &dataset);
        }
    };
}

/// The tests that say all there is to say at the smallest size.
macro_rules! tests_at_the_smallest_size {
    ($other:expr $(, #[$carried:meta])?) => {
        #[test]
        $(#[$carried])?
        fn it_answers_the_same_without_herdr() {
            let dataset = Dataset::written(Size::Small);
            dataset.has_no_herdr();
            answers_the_same(&$other, Size::Small, &dataset);
        }

        #[test]
        $(#[$carried])?
        fn it_answers_the_same_of_what_is_rarer() {
            let dataset = Dataset::written(Size::Small);
            dataset.holds_what_is_rarer();
            prints_the_same(&$other, &dataset);
            draws_the_same(&$other, Size::Small, &dataset, FOLDING, "q");
        }

        #[test]
        $(#[$carried])?
        fn it_prints_the_same_json_without_any_one_read_of_a_tracker() {
            let whole = Dataset::written(Size::Small);
            for call in whole.reads_of("kadath") {
                let dataset = Dataset::written(Size::Small);
                dataset.refuses("kadath", &call);
                prints_the_same(&$other, &dataset);
            }
        }
    };
}

mod bdi_itself {
    use super::*;

    tests_of!(bdi(), Size::Small);
    tests_at_the_smallest_size!(bdi());
}

mod the_executable_named {
    use super::*;

    tests_at_the_smallest_size!(
        the_executable_named(),
        #[ignore = "BDI_COMPARED names what to compare"]
    );

    mod small {
        use super::*;

        tests_of!(
            the_executable_named(),
            Size::Small,
            #[ignore = "BDI_COMPARED names what to compare"]
        );
    }

    mod typical {
        use super::*;

        tests_of!(
            the_executable_named(),
            Size::Typical,
            #[ignore = "BDI_COMPARED names what to compare"]
        );
    }

    mod large {
        use super::*;

        tests_of!(
            the_executable_named(),
            Size::Large,
            #[ignore = "BDI_COMPARED names what to compare"]
        );
    }
}

/// What a comparison says of an executable that is not `bdi`.
mod a_difference {
    use super::*;

    /// A script beside `dataset` that does this, with `bdi`'s path in `$bdi`.
    fn a_bdi_that(dataset: &Dataset, does: &str) -> PathBuf {
        let script = dataset.path().join("other");
        let _alone = compared::alone();
        std::fs::write(
            &script,
            format!("#!/bin/sh\nbdi={}\n{does}\n", quoted(bdi())),
        )
        .expect("the script is ours");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("the script is ours");
        script
    }

    fn quoted(path: &Path) -> String {
        let path = path.to_str().expect("the path is text");
        format!("'{}'", path.replace('\'', r"'\''"))
    }

    fn told_by(comparison: impl FnOnce() + std::panic::UnwindSafe) -> String {
        let failed = std::panic::catch_unwind(comparison).expect_err("they differ");
        terminal::said_by(&failed)
    }

    #[test]
    fn in_one_value_of_the_json_is_told_by_where_it_is() {
        let dataset = Dataset::written(Size::Small);
        let other = a_bdi_that(
            &dataset,
            r#""$bdi" "$@" | sed 's/"title": "Reopen the old crossing"/"title": "Close it"/'"#,
        );
        let told = told_by(|| prints_the_same(&other, &dataset));
        assert!(
            told.contains(r#".trees[0].title: bdi: "Reopen the old crossing", it: "Close it""#),
            "{told}"
        );
    }

    #[test]
    fn in_nothing_but_how_the_json_is_laid_out_is_none() {
        let dataset = Dataset::written(Size::Small);
        let other = a_bdi_that(&dataset, r#""$bdi" "$@" | sed 's/^ *//'"#);
        prints_the_same(&other, &dataset);
    }

    #[test]
    fn in_a_key_written_twice_is_told_whatever_the_second_says() {
        let dataset = Dataset::written(Size::Small);
        let other = a_bdi_that(
            &dataset,
            r#""$bdi" "$@" | sed 's/"filter": /"filter": "none", "filter": /'"#,
        );
        let told = told_by(|| prints_the_same(&other, &dataset));
        assert!(
            told.contains(".filter: it writes this more than once"),
            "{told}"
        );
    }

    #[test]
    fn in_what_bd_is_asked_is_told_though_the_json_is_the_same() {
        let dataset = Dataset::written(Size::Small);
        let other = a_bdi_that(
            &dataset,
            r#"bd -C "$HOME/kadath" close kad-1 2>/dev/null; exec "$bdi" "$@""#,
        );
        let told = told_by(|| prints_the_same(&other, &dataset));
        assert!(told.contains("close kad-1"), "{told}");
    }

    #[test]
    fn in_how_it_exits_is_told_though_the_json_is_the_same() {
        let dataset = Dataset::written(Size::Small);
        let other = a_bdi_that(&dataset, r#""$bdi" "$@"; echo woe >&2; exit 3"#);
        let told = told_by(|| prints_the_same(&other, &dataset));
        assert!(told.contains("exit status: 3"), "{told}");
        assert!(told.contains("woe"), "{told}");
    }

    #[test]
    fn in_never_finishing_is_told() {
        let dataset = Dataset::written(Size::Small);
        let mut waits = Command::new("sh");
        waits.args(["-c", "sleep 60"]);
        let ran = json::Printing::by("it", waits, &dataset.path().join("printed"), 1 << 20);
        let told = told_by(move || {
            ran.finished_in(Duration::from_millis(100));
        });
        assert!(told.contains("it had not finished in 100ms"), "{told}");
    }

    #[test]
    fn in_printing_without_end_is_told() {
        let dataset = Dataset::written(Size::Small);
        let mut prints = Command::new("sh");
        prints.args(["-c", "exec yes"]);
        let ran = json::Printing::by("it", prints, &dataset.path().join("printed"), 1 << 20);
        let printed = ran.finished_in(Duration::from_secs(30));
        assert!(!printed.status.success(), "{}", printed.status);
    }

    #[test]
    fn is_not_waited_for_in_what_an_executable_leaves_running() {
        let dataset = Dataset::written(Size::Small);
        let mut leaves = Command::new("sh");
        leaves.args(["-c", "sleep 60 & echo done"]);
        let ran = json::Printing::by("it", leaves, &dataset.path().join("printed"), 1 << 20);
        let printed = ran.finished_in(Duration::from_secs(30));
        assert_eq!(printed.stdout, b"done\n");
    }

    #[test]
    fn in_leaving_before_the_tree_is_drawn_is_told_at_once() {
        let dataset = Dataset::written(Size::Small);
        let other = a_bdi_that(&dataset, "echo no tree here; exit 4");
        let told = told_by(|| draws_the_same(&other, Size::Small, &dataset, MOVING, "q"));
        assert!(told.contains("it exited, exit status: 4"), "{told}");
        assert!(told.contains("no tree here"), "{told}");
    }
}

mod a_screen {
    use super::*;
    use compared::tree::differences;
    use pretty_assertions::assert_eq;
    use ratatui::style::{Color, Modifier};

    fn after(written: &str) -> Screen {
        let mut screen = Screen::new(3, 10);
        screen.take(written.as_bytes());
        assert_eq!(screen.not_understood().len(), 0, "{written:?}");
        screen
    }

    #[track_caller]
    fn assert_alike(one: &str, other: &str) {
        assert_eq!(after(one).seen(), after(other).seen());
    }

    #[track_caller]
    fn assert_apart(one: &str, other: &str) {
        let found = differences(&after(one).seen(), &after(other).seen());
        assert_ne!(found, Vec::<String>::new(), "{one:?} and {other:?}");
    }

    #[test]
    fn drawn_by_different_bytes_is_the_same_screen() {
        for (one, other) in [
            // Where the cursor is put, and in what order.
            ("ab\x1b[2;1Hcd", "\x1b[2;1Hcd\x1b[1;1Hab\x1b[2;3H"),
            ("a\x1b[1;5Hb", "a   b"),
            ("ab\r\ncd", "ab\x1b[1B\x1b[2Dcd"),
            // The names a colour has.
            ("\x1b[31ma", "\x1b[38;5;1ma"),
            ("\x1b[91ma", "\x1b[38;5;9ma"),
            ("\x1b[38;2;1;2;3ma", "\x1b[38:2::1:2:3ma"),
            ("\x1b[38;2;1;2;3;1ma", "\x1b[38:2:1:2:3;1ma"),
            ("\x1b[1;31ma", "\x1b[1m\x1b[31ma"),
            // What is written over, erased, or never seen.
            ("xyz\x1b[1;1Habc", "abc"),
            ("abc\x1b[2D\x1b[K\x1b[1;4H", "a  "),
            ("a\x1b[31;1m ", "a "),
            ("\x1b[7;41m ", "\x1b[7;42m "),
            ("\x1b[7;31m ", "\x1b[41m "),
            ("\x1b[7;3;31m ", "\x1b[41m "),
            ("\x1b[7;1m ", "\x1b[7m "),
            ("\x1b[58;5;1ma", "a"),
            // A row filled to its end, and the one after it.
            ("0123456789a", "0123456789\r\na"),
            ("灯", "\x1b[1;2H \x1b[1;1H灯"),
        ] {
            assert_alike(one, other);
        }
    }

    #[test]
    fn that_a_reader_could_tell_apart_is_not_the_same() {
        for (one, other) in [
            ("a", "b"),
            ("\x1b[31ma", "a"),
            ("\x1b[31ma", "\x1b[91ma"),
            ("\x1b[41m ", " "),
            ("\x1b[7m ", " "),
            ("\x1b[7;31m ", "\x1b[7;32m "),
            ("\x1b[4m ", " "),
            ("\x1b[1ma", "a"),
            ("\x1b[2ma", "\x1b[1ma"),
            ("\x1b[3ma", "a"),
            ("\x1b[9ma", "a"),
            ("\x1b[5ma", "\x1b[6ma"),
            ("\x1b[4;58;5;1ma", "\x1b[4ma"),
            ("\x1b]8;;https://forge.invalid/1\x1b\\a", "a"),
            // Where the cursor is, and whether it is there.
            ("a\x1b[1;1H", "a"),
            ("a\x1b[?25l", "a"),
        ] {
            assert_apart(one, other);
        }
    }

    #[test]
    fn whose_words_are_the_same_is_told_apart_by_its_look() {
        let found = differences(&after("\x1b[1ma").seen(), &after("a").seen());
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("at column 0"), "{found:?}");
        assert!(found[0].contains("BOLD"), "{found:?}");
    }

    #[test]
    fn of_another_size_is_told_apart_where_the_words_are_the_same() {
        let [mut one, mut other] = [Screen::new(3, 10), Screen::new(2, 12)];
        one.take(b"a");
        other.take(b"a");
        assert_eq!(
            differences(&one.seen(), &other.seen()),
            [
                "bdi: 3 rows, it: 2",
                "row 0: bdi: 10 wide, it: 12",
                "row 1: bdi: 10 wide, it: 12",
            ]
        );
    }

    #[test]
    fn is_the_same_however_the_bytes_were_cut() {
        let written = "\x1b[1;38;5;3m灯\x1b[0m é\x1b]8;;https://forge.invalid/1\x1b\\x\x1b]8;;\x07";
        let mut in_pieces = Screen::new(3, 10);
        for byte in written.as_bytes() {
            in_pieces.take(&[*byte]);
        }
        assert_eq!(in_pieces.seen(), after(written).seen());
        assert_eq!(in_pieces.seen().row(0), "灯 éx");
    }

    #[test]
    fn joins_a_mark_to_the_character_it_is_written_after() {
        let seen = after("e\u{301}灯\u{fe0e}\x1b[2;9Hxy\u{301}").seen();
        assert_eq!(seen.rows[0][0].text, "e\u{301}");
        assert_eq!(seen.rows[0][1].text, "灯\u{fe0e}");
        assert_eq!(seen.rows[1][9].text, "y\u{301}");
    }

    #[test]
    fn cut_through_a_wide_character_loses_the_whole_of_it() {
        let mut cut = after("灯");
        cut.resize(3, 1);
        cut.resize(3, 10);
        assert_eq!(cut.seen().rows, after("").seen().rows);
    }

    #[test]
    fn half_written_over_loses_the_whole_of_a_wide_character() {
        assert_alike("灯\x1b[1;2Ha", " a");
        assert_alike("灯\x1b[1;1Ha\x1b[1;3H", "a ");
    }

    #[test]
    fn puts_back_what_was_beneath_the_alternate_one() {
        let screen = after("before\x1b[?1049h\x1b[Hdrawn\x1b[?1049l");
        assert!(!screen.seen().is_alternate);
        assert_eq!(screen.seen(), after("before").seen());
        assert!(after("\x1b[?1049h").seen().is_alternate);
    }

    #[test]
    fn keeps_the_cursor_saved_on_it_apart_from_the_one_beneath() {
        assert_alike(
            "ab\x1b[?1049h\x1b[3;4H\x1b7\x1b[?1049l",
            "ab\x1b[?1049h\x1b[?1049l",
        );
    }

    #[test]
    fn keeps_the_look_in_force_with_a_saved_cursor() {
        assert_alike("\x1b[31m\x1b7\x1b[0mab\x1b8c", "\x1b[31mc\x1b[0mb\x1b[1;2H");
    }

    #[test]
    fn drawn_on_the_ordinary_screen_is_not_one_drawn_on_the_alternate() {
        assert_apart("a", "\x1b[?1049ha");
    }

    #[test]
    fn says_whether_it_waits_for_the_end_of_something() {
        assert!(after("a\x1b]0;tit").is_unfinished());
        assert!(after("a\x1b[?2026hb").is_unfinished());
        assert!(!after("a\x1b]0;title\x07\x1b[?2026hb\x1b[?2026l").is_unfinished());
    }

    #[test]
    fn begun_as_one_frame_is_shown_only_once_it_is_whole() {
        assert_alike("a\x1b[?2026h\rb", "a");
        assert_alike("a\x1b[?2026h\rb\x1b[?2026l", "b");
    }

    #[test]
    fn scrolls_when_a_row_is_wanted_below_the_last() {
        let seen = after("1\r\n2\r\n3\r\n4").seen();
        assert_eq!(seen.text(), "2\n3\n4");
    }

    #[test]
    fn keeps_every_part_of_how_a_cell_looks() {
        let seen = after("\x1b[1;3;4;33;48;2;1;2;3ma").seen();
        let look = &seen.rows[0][0].look;
        assert_eq!(look.text, Color::Indexed(3));
        assert_eq!(look.background, Color::Rgb(1, 2, 3));
        assert_eq!(
            look.attributes,
            Modifier::BOLD | Modifier::ITALIC | Modifier::UNDERLINED
        );
    }

    #[test]
    fn names_what_it_was_told_and_does_not_know() {
        for unknown in [
            "\x1b]4;1;rgb:00/ff/00;2;?\x07",
            "\x1b[5L",
            "\x1b[4:3m",
            "\x1b[38:2:0:255:0:0m",
            "\x1b[?7l",
            "\x1bPq\x1b\\",
            "\x1b(0",
        ] {
            let mut screen = Screen::new(3, 10);
            screen.take(unknown.as_bytes());
            let named = unknown.as_bytes().escape_ascii().to_string();
            assert!(screen.not_understood().contains(&named), "{unknown:?}");
        }
    }
}
