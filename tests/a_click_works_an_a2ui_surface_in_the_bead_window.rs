//! A click on an A2UI surface's Button or input in the bead window of a real
//! `bdi` does what the key on it does: a CheckBox is ticked, an option is
//! chosen, and the Button answers the bead with what they were set to. The
//! field and the Send under a surface with no Button that answers take the
//! reader's own words, and a surface with one gets neither.
//!
//! The terminal reports a click as an SGR mouse report on the wire, so this
//! is the test that `bdi` hears one where the surface drew a control and
//! that the write it makes reaches `bd`.

mod terminal;

use std::time::{Duration, Instant};

use terminal::driver::{Driven, GIVING_UP};
use terminal::shims::ShimmedTracker;
use terminal::{a_home_naming_one_project_settled, a_socket_of_its_own, rows_drawn};

const ROWS: u16 = 60;
const COLS: u16 = 120;

/// A gap this long between bytes means the frame is drawn.
const A_SILENCE: Duration = Duration::from_millis(300);

/// The surface key the config names.
const SETTINGS: &str = "[a2ui]\nsurface_key = \"a2ui_surface\"\n";

/// The shared fixture with a Notes field, a CheckBox, a ChoicePicker of each
/// variant, a DateTimeInput and a Button sending them all.
const INPUTS: &str = include_str!("../docs/a2ui-fixtures/inputs.surface.json");

/// The shared fixture with a TextField for the reader's own words, and a
/// Button that sends them.
const OWN_WORDS: &str = include_str!("../docs/a2ui-fixtures/own-words.surface.json");

/// The shared fixture whose Buttons only dismiss the bead.
const DISMISSING: &str = include_str!("../docs/a2ui-fixtures/dismiss.surface.json");

/// The shared fixture that takes a tide, a pilot and a tug, with no Button.
const NO_BUTTON: &str = include_str!("../docs/a2ui-fixtures/send-without-button.surface.json");

/// The bead the fixture's surface is stored for.
const THE_BEAD: &str = "ark-7d6";

/// `a`, `g` and `j`: every tree rather than only the staffed ones, back to
/// the top, and down onto the bead, which is the one root. Then `Enter`
/// opens the bead window over it.
const OPEN_THE_BEAD: &[u8] = b"agj\r";

/// A tracker holding one open bead `id`, labelled `human`, that stores
/// `surface`.
fn a_bead_awaiting_a_human(id: &str, surface: &str) -> String {
    serde_json::json!([{
        "id": id,
        "title": "Book the dredger for the north berth",
        "status": "open",
        "priority": 2,
        "issue_type": "task",
        "labels": ["human"],
        "metadata": {"a2ui_surface": surface},
        "created_at": "2027-03-01T09:00:00Z",
    }])
    .to_string()
}

/// A `bdi` with the bead window open on the one bead `id`, which stores
/// `surface`, and the tracker it reads.
fn bdi_on(named: &str, id: &str, surface: &str) -> (Driven, ShimmedTracker) {
    let home = a_home_naming_one_project_settled(named, SETTINGS);
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(&a_bead_awaiting_a_human(id, surface));
    let mut environment = tracker.environment();
    environment.push(a_socket_of_its_own(&home));
    let mut bdi = Driven::bdi(ROWS, COLS, home, &environment);
    bdi.settle(A_SILENCE, GIVING_UP);
    bdi.send(OPEN_THE_BEAD);
    bdi.settle(A_SILENCE, GIVING_UP);
    (bdi, tracker)
}

/// The response to the bead `id` that bd was asked to make, once it was.
fn the_response(bdi: &mut Driven, tracker: &ShimmedTracker, id: &str) -> String {
    let started = Instant::now();
    loop {
        let called = tracker.calls().join("\n");
        let response = called
            .split_once("human respond --response=")
            .and_then(|(_, rest)| rest.split_once(&format!(" -- {id}")));
        if let Some((response, _)) = response {
            return response.to_string();
        }
        assert!(
            started.elapsed() < GIVING_UP,
            "nothing answered the bead. bd was asked {called:?}\n{}",
            bdi.timeline()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The screen as it stands, drawn whole by a resize to `rows`.
fn the_screen(bdi: &mut Driven, rows: u16) -> Vec<String> {
    let repainted = bdi.resize(rows, COLS);
    rows_drawn(&bdi.answer_to(repainted, GIVING_UP))
}

/// Where `drawn_as` starts on `screen`, as the 1-based column and row an SGR
/// mouse report names.
fn where_drawn(screen: &[String], drawn_as: &str) -> (usize, usize) {
    screen
        .iter()
        .enumerate()
        .find_map(|(row, said)| {
            let at = said.find(drawn_as)?;
            Some((said[..at].chars().count() + 1, row + 1))
        })
        .unwrap_or_else(|| panic!("{drawn_as:?} is on no row of {screen:#?}"))
}

/// A left click on `drawn_as`, pressed and let go, as a terminal reports one.
fn click_on(bdi: &mut Driven, screen: &[String], drawn_as: &str) {
    let (column, row) = where_drawn(screen, drawn_as);
    bdi.send(format!("\x1b[<0;{column};{row}M\x1b[<0;{column};{row}m").as_bytes());
    bdi.settle(A_SILENCE, GIVING_UP);
}

/// Click the field for the reader's own words, which holds none yet, and
/// type `words` into it.
fn type_a_response(bdi: &mut Driven, rows: u16, words: &str) {
    let screen = the_screen(bdi, rows);
    click_on(bdi, &screen, "Response: —");
    bdi.send(format!("{words}\r").as_bytes());
    bdi.settle(A_SILENCE, GIVING_UP);
}

/// `screen` offers no answer but the surface's own.
fn assert_no_response_offered(screen: &[String]) {
    for offered in ["Response:", "[ Respond ]"] {
        assert!(
            !screen.iter().any(|row| row.contains(offered)),
            "{offered:?} is drawn on {screen:#?}"
        );
    }
}

/// A CheckBox ticked and an option chosen go with the one press on the
/// Button, and so does every input left as it was. The Button answers the
/// bead, so the window draws no answer of its own under the surface.
#[test]
fn a_press_on_a_button_sends_every_input() {
    let (mut bdi, tracker) = bdi_on("a2ui-click", THE_BEAD, INPUTS);

    let screen = the_screen(&mut bdi, ROWS + 1);
    assert_no_response_offered(&screen);
    click_on(&mut bdi, &screen, "☐ Tow the barge in");
    let screen = the_screen(&mut bdi, ROWS);
    click_on(&mut bdi, &screen, "○ Night crew");

    let screen = the_screen(&mut bdi, ROWS + 1);
    for changed in ["☑ Tow the barge in", "○ Day crew", "◉ Night crew"] {
        where_drawn(&screen, changed);
    }
    click_on(&mut bdi, &screen, "[ Book it ]");

    let response = the_response(&mut bdi, &tracker, THE_BEAD);
    let (said, action) = response
        .rsplit_once("\na2ui-action: ")
        .unwrap_or_else(|| panic!("a Button's answer ends with its action: {response}"));
    let (_, given) = said.split_once('\n').expect("the answer opens with a line");
    assert_eq!(
        given,
        "The layout as it stands:\n\
         - Notes for the skipper (/input/note): \"\"\n\
         - Tow the barge in (/input/tow): true\n\
         - Which berths? (/input/berths): []\n\
         - Which crew? (/input/crew): [\"night\"]\n\
         - Start (/input/start): \"2027-03-15T06:30:00\""
    );
    for sent in [r#""tow":true"#, r#""crew":["night"]"#, r#""berths":[]"#] {
        assert!(action.contains(sent), "{sent} is not in {action}");
    }
}

/// A surface that gives the reader a TextField for their own words, and a
/// Button without checks to send them, takes an answer in words though its
/// other Button is held back.
#[test]
fn words_typed_into_a_surfaces_own_field_reach_bd_with_its_button() {
    let (mut bdi, tracker) = bdi_on("a2ui-own-words", "ark-7f3", OWN_WORDS);
    let screen = the_screen(&mut bdi, ROWS + 1);
    assert_no_response_offered(&screen);
    where_drawn(&screen, "Pick a berth first");
    click_on(&mut bdi, &screen, "Something else:");
    bdi.send(b"Swing her at anchor.\r");
    bdi.settle(A_SILENCE, GIVING_UP);
    let screen = the_screen(&mut bdi, ROWS);
    click_on(&mut bdi, &screen, "[ Answer in my own words ]");

    let response = the_response(&mut bdi, &tracker, "ark-7f3");
    assert!(
        response.starts_with(
            "Neither berth\n\
             The layout as it stands:\n\
             - Which berth? (/input/berth): []\n\
             - Something else (/input/other): \"Swing her at anchor.\"\n\
             a2ui-action: "
        ),
        "{response}"
    );
    assert!(
        response.contains(r#""context":{"other":"Swing her at anchor."}"#),
        "{response}"
    );
}

/// A Send under a surface whose Buttons only dismiss answers in plain text
/// with the words typed and every input, and chooses no Button.
#[test]
fn a_send_under_a_surface_with_a_button_that_dismisses_answers_in_plain_text() {
    let (mut bdi, tracker) = bdi_on("a2ui-send", "ark-7d8", DISMISSING);
    type_a_response(&mut bdi, ROWS + 1, "Yes, before the regatta.");
    let screen = the_screen(&mut bdi, ROWS);
    click_on(&mut bdi, &screen, "[ Respond ]");

    assert_eq!(
        the_response(&mut bdi, &tracker, "ark-7d8"),
        "Yes, before the regatta.\n\
         The layout as it stands:\n\
         - Why not? (/input/why): null"
    );
}

/// A surface with no Button shows its Send from the start, and the Send
/// answers with the words typed and every input.
#[test]
fn a_send_under_a_surface_with_no_button_answers_in_plain_text() {
    let (mut bdi, tracker) = bdi_on("a2ui-no-button", "ark-7e8", NO_BUTTON);
    let screen = the_screen(&mut bdi, ROWS + 1);
    where_drawn(&screen, "[ Respond ]");
    click_on(&mut bdi, &screen, "☐ Send a pilot");
    type_a_response(&mut bdi, ROWS, "On the evening tide.");
    let screen = the_screen(&mut bdi, ROWS + 1);
    click_on(&mut bdi, &screen, "[ Respond ]");

    assert_eq!(
        the_response(&mut bdi, &tracker, "ark-7e8"),
        "On the evening tide.\n\
         The layout as it stands:\n\
         - Which tide? (/input/tide): []\n\
         - Send a pilot (/input/pilot): true\n\
         - Send a tug (\"/input/tug\\nto the lock\"): null"
    );
}
