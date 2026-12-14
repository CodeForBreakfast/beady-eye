//! A click on an A2UI surface's Button or input in the bead window of a real
//! `bdi` does what the key on it does: a CheckBox is ticked, an option is
//! chosen, and the Button answers the bead with what they were set to.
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

/// The bead the fixture's surface is stored for.
const THE_BEAD: &str = "ark-7d6";

/// `a`, `g` and `j`: every tree rather than only the staffed ones, back to
/// the top, and down onto the bead, which is the one root. Then `Enter`
/// opens the bead window over it.
const OPEN_THE_BEAD: &[u8] = b"agj\r";

/// A tracker holding one open bead, labelled `human`, that stores the
/// fixture's surface.
fn a_bead_awaiting_a_human() -> String {
    serde_json::json!([{
        "id": THE_BEAD,
        "title": "Book the dredger for the north berth",
        "status": "open",
        "priority": 2,
        "issue_type": "task",
        "labels": ["human"],
        "metadata": {"a2ui_surface": INPUTS},
        "created_at": "2027-03-01T09:00:00Z",
    }])
    .to_string()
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

#[test]
fn a_click_ticks_a_checkbox_chooses_an_option_and_presses_a_button() {
    let home = a_home_naming_one_project_settled("a2ui-click", SETTINGS);
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(&a_bead_awaiting_a_human());
    let mut environment = tracker.environment();
    environment.push(a_socket_of_its_own(&home));
    let mut bdi = Driven::bdi(ROWS, COLS, home, &environment);
    bdi.settle(A_SILENCE, GIVING_UP);
    bdi.send(OPEN_THE_BEAD);
    bdi.settle(A_SILENCE, GIVING_UP);

    let screen = the_screen(&mut bdi, ROWS + 1);
    click_on(&mut bdi, &screen, "☐ Tow the barge in");
    let screen = the_screen(&mut bdi, ROWS);
    click_on(&mut bdi, &screen, "○ Night crew");

    let screen = the_screen(&mut bdi, ROWS + 1);
    for changed in ["☑ Tow the barge in", "○ Day crew", "◉ Night crew"] {
        where_drawn(&screen, changed);
    }

    click_on(&mut bdi, &screen, "[ Book it ]");
    let responded = || {
        let called = tracker.calls().join("\n");
        (called.contains("human respond --response=") && called.contains(&format!("-- {THE_BEAD}")))
            .then_some(called)
    };
    let started = Instant::now();
    while responded().is_none() && started.elapsed() < GIVING_UP {
        std::thread::sleep(Duration::from_millis(50));
    }
    let called = responded().unwrap_or_else(|| {
        panic!(
            "the Button answered nothing. bd was asked {:?}\n{}",
            tracker.calls(),
            bdi.timeline()
        )
    });
    for sent in [r#""tow":true"#, r#""crew":["night"]"#, r#""berths":[]"#] {
        assert!(called.contains(sent), "{sent} is not in {called}");
    }
}
