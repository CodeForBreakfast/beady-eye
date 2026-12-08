//! A write made from the bead window of a real `bdi` says where it stands:
//! the screen says it is under way while bd has yet to answer, and once bd
//! has taken it the window stops offering what the write made pointless.
//!
//! bd is held on the write, which is the only way a test reaches the frames
//! drawn while one is in flight. Once bd takes the response, the read its
//! answer asks for is held in turn, which is the only way a test reaches the
//! frames drawn after bd has answered and before a read says how the bead
//! now stands.

mod terminal;

use std::time::Duration;

use terminal::driver::{Driven, GIVING_UP};
use terminal::shims::ShimmedTracker;
use terminal::{
    a_home_naming_one_project, a_socket_of_its_own, rows_drawn, whole_frames_until, window_over,
};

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

/// The same bead once bd has taken the response, which closes it.
fn the_bead_responded_to() -> String {
    serde_json::json!([{
        "id": THE_BEAD,
        "title": "Book the dredger for the north berth",
        "status": "closed",
        "priority": 2,
        "issue_type": "task",
        "labels": ["human"],
        "created_at": "2027-03-01T09:00:00Z",
        "updated_at": "2027-03-01T09:05:00Z",
        "closed_at": "2027-03-01T09:05:00Z",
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

/// The window's own keys, which the foot always offers.
const THE_FOOT: &str = "Esc back";

/// Whether any row of `screen` but its foot holds `said`. The foot says
/// what bd answered until the next key, in the words the head uses.
fn the_window_says(screen: &[u8], said: &str) -> bool {
    rows_drawn(screen)
        .iter()
        .any(|row| !row.contains(THE_FOOT) && row.contains(said))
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
        the_window_says(&in_flight, "responding"),
        "nothing says the response is under way:\n{}",
        shown(&in_flight)
    );

    tracker.holds(&the_bead_responded_to());
    tracker.hang_on("list");
    let mut rows = ROWS;
    let answered = whole_frames_until(&mut bdi, &mut rows, ROWS + 1, COLS, GIVING_UP, |frame| {
        the_window_says(frame, "responded to")
    });
    assert!(
        the_window_says(&answered, "responded to"),
        "the window does not say the response was made:\n{}",
        shown(&answered)
    );
    assert_eq!(
        window_over(&answered).as_deref(),
        Some(THE_BEAD),
        "the window is not over the bead it responded to:\n{}",
        shown(&answered)
    );
    assert!(
        says(&answered, "open · P2"),
        "a read has said how the bead stands since bd answered:\n{}",
        shown(&answered)
    );
    for offered in OFFERED {
        assert!(
            !says(&answered, offered),
            "{offered:?} is still offered once bd took the response:\n{}",
            shown(&answered)
        );
    }
    assert!(
        !says(&answered, "responding"),
        "the response is still said to be under way:\n{}",
        shown(&answered)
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
