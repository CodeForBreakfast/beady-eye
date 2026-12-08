//! A write made from the bead window of a real `bdi` says where it stands:
//! the screen says it is under way while bd has yet to answer, and once bd
//! has taken it the window stops offering what the write made pointless.
//!
//! bd is held on the write, which is the only way a test reaches the frames
//! drawn while one is in flight. The tracker keeps answering reads from the
//! capture it was given, so the bead is still read as waiting for a human
//! after bd has taken the response, as a collection that read it before the
//! write landed would read it.

mod terminal;

use std::time::Duration;

use terminal::driver::{Driven, GIVING_UP};
use terminal::shims::ShimmedTracker;
use terminal::{a_home_naming_one_project, a_socket_of_its_own, rows_drawn, window_over};

const ROWS: u16 = 40;
const COLS: u16 = 160;

/// A gap this long between bytes means the frame is drawn.
const A_SILENCE: Duration = Duration::from_millis(300);

const THE_BEAD: &str = "ark-7d6";

/// `a`, `g` and `j`: every tree rather than only the staffed ones, back to
/// the top, and down onto the bead, which is the one root. Then `Enter`
/// opens the bead window over it.
const OPEN_THE_BEAD: &[u8] = b"agj\r";

/// `R`, the response typed, and `Enter`.
const RESPOND: &[u8] = b"Ryes\r";

/// The response as `bdi bd` asks bd for it.
const RESPONDED: &str = "human respond --response=yes -- ark-7d6";

/// What the bead window's row of keys offers for a response and a dismissal.
const OFFERED: [&str; 2] = ["R respond", "X dismiss"];

/// A tracker holding one open bead, labelled `human`.
fn a_bead_awaiting_a_human() -> String {
    serde_json::json!([{
        "id": THE_BEAD,
        "title": "Book the dredger for the north berth",
        "status": "open",
        "priority": 2,
        "issue_type": "task",
        "labels": ["human"],
        "created_at": "2027-03-01T09:00:00Z",
        "updated_at": "2027-03-01T09:00:00Z",
    }])
    .to_string()
}

/// The screen as it stands, drawn whole by a resize.
fn the_screen(bdi: &mut Driven, rows: u16) -> Vec<u8> {
    let repainted = bdi.resize(rows, COLS);
    bdi.answer_to(repainted, GIVING_UP)
}

/// Whether any row of `screen` holds `said`.
fn says(screen: &[u8], said: &str) -> bool {
    rows_drawn(screen).iter().any(|row| row.contains(said))
}

/// The screen a row to a line, for a failure to show.
fn shown(screen: &[u8]) -> String {
    rows_drawn(screen).join("\n")
}

#[test]
fn a_response_is_said_to_be_under_way_until_bd_answers_and_then_is_not_offered_again() {
    let home = a_home_naming_one_project("write-says-where-it-stands");
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(&a_bead_awaiting_a_human());
    tracker.answers_with(RESPONDED, "✔ Bead ark-7d6 closed with response.\n");
    let mut environment = tracker.environment();
    environment.push(a_socket_of_its_own(&home));
    let mut bdi = Driven::bdi(ROWS, COLS, home, &environment);
    bdi.settle(A_SILENCE, GIVING_UP);
    bdi.send(OPEN_THE_BEAD);
    bdi.settle(A_SILENCE, GIVING_UP);

    let before = the_screen(&mut bdi, ROWS + 1);
    for offered in OFFERED {
        assert!(
            says(&before, offered),
            "{offered:?} is not offered before the write:\n{}",
            shown(&before)
        );
    }

    tracker.hang_on("human respond");
    bdi.send(RESPOND);
    tracker.wait_until_holding(GIVING_UP);
    bdi.settle(A_SILENCE, GIVING_UP);
    let in_flight = the_screen(&mut bdi, ROWS);
    assert!(
        says(&in_flight, "responding"),
        "nothing says the response is under way:\n{}",
        shown(&in_flight)
    );

    tracker.let_go();
    bdi.read_until(b"responded", GIVING_UP);
    bdi.settle(A_SILENCE, GIVING_UP);
    let after = the_screen(&mut bdi, ROWS + 1);
    assert_eq!(
        window_over(&after).as_deref(),
        Some(THE_BEAD),
        "the window is not over the bead it responded to:\n{}",
        shown(&after)
    );
    for offered in OFFERED {
        assert!(
            !says(&after, offered),
            "{offered:?} is still offered once bd took the response:\n{}",
            shown(&after)
        );
    }
    assert!(
        !says(&after, "responding"),
        "the response is still said to be under way:\n{}",
        shown(&after)
    );
    assert_eq!(
        tracker
            .calls()
            .iter()
            .filter(|call| *call == RESPONDED)
            .count(),
        1
    );
}
