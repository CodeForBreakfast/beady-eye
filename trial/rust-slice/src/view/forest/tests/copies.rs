//! A bead drawn more than once, and which of its copies the fold rule opens.

use super::*;
use pretty_assertions::assert_eq;

/// A bead reachable from two roots is drawn in both their trees, and the
/// selection has to be able to sit on either copy. `find_cursor` took the
/// first line carrying the handle, so the redraw that follows every
/// action pulled a step onto the lower copy back up to the upper one, and
/// the list below it could not be walked into at all.
#[test]
fn stepping_down_past_a_bead_drawn_twice_reaches_the_bottom_of_the_list() {
    let mut forest = flatten(overlapping(&panes_on(&["qua-1.2", "wha-2.1"])));
    assert_eq!(
        lines_of(&forest, "qua-1.2").len(),
        2,
        "{:#?}",
        sketch(&forest)
    );
    let drawn = forest.lines().len();

    assert_eq!(
        walk_down(&mut forest),
        (0..drawn).collect::<Vec<usize>>(),
        "{:#?}",
        sketch(&forest)
    );
}

/// The forest holds the trees it was handed, not copies of them. A
/// collection landing while the reader moves is a stall on top of the
/// keystroke it arrives beside, and copying every tree into the forest
/// was most of that stall.
#[test]
fn the_forest_holds_the_trees_it_was_handed_rather_than_copies() {
    let handed = snapshot();
    let trees = handed.trees.clone();
    let mut forest = flatten(handed);
    assert_held_exactly(&forest, &trees);

    let again = snapshot();
    let trees = again.trees.clone();
    forest.refresh(again);
    assert_held_exactly(&forest, &trees);
}

fn assert_held_exactly(forest: &Forest, trees: &[Arc<Tree>]) {
    assert_eq!(forest.snapshot().trees.len(), trees.len());
    for (held, was) in forest.snapshot().trees.iter().zip(trees) {
        assert!(Arc::ptr_eq(held, was), "{} was copied", was.root);
        assert_eq!(
            Arc::strong_count(was),
            4,
            "{} is held by collected, trees, the lines drawn from it and this test, and nothing else",
            was.root
        );
    }
}

/// Each copy of a bead drawn twice folds over a list of its own, so
/// shutting one says nothing about the other. Both carried the same
/// handle, so one keystroke shut them both and the reader lost a list
/// they had never been looking at.
#[test]
fn folding_one_copy_of_a_bead_drawn_twice_leaves_the_other_open() {
    let mut forest = flatten(overlapping(&panes_on(&[
        "qua-1.2",
        "qua-1.2.1",
        "wha-2.1",
        "wha-2.2",
    ])));
    let [upper, lower] = copies_of(&forest, "qua-1.2");

    step_onto(&mut forest, lower);
    forest.apply(Action::ToggleFold);

    assert_eq!(
        forest.lines()[upper].folded,
        Some(true),
        "{:#?}",
        sketch(&forest)
    );
}

/// The tree whose bead is drawn twice, with the way down to the second line
/// of it opened by hand: a fresh forest opens the way to one line alone.
fn both_lines_drawn() -> Forest {
    let mut forest = flatten(drawn_twice_in_one_tree());
    let second_way = lines_of(&forest, "dun-8.2")[0];
    step_onto(&mut forest, second_way);
    forest.apply(Action::ExpandOrChild);
    forest
}

/// The same bead under two parents in one tree, which is what a `blocks`
/// edge drawn as nesting gives: the copies share a root as well as a key,
/// so nothing but the way down to them tells them apart.
///
/// Each copy is opened against the way the other one rests, so a fold
/// remembered against the bead rather than against the line would have to
/// give one of them the other's answer.
#[test]
fn folding_one_copy_of_a_bead_drawn_twice_in_one_tree_leaves_the_other_alone() {
    let mut forest = both_lines_drawn();
    let [_, lower] = copies_of(&forest, "dun-9");

    step_onto(&mut forest, lower);
    forest.apply(Action::ToggleFold);
    let [upper, _] = copies_of(&forest, "dun-9");
    step_onto(&mut forest, upper);
    forest.apply(Action::ToggleFold);

    let [upper, lower] = copies_of(&forest, "dun-9");
    assert_eq!(
        (forest.lines()[upper].folded, forest.lines()[lower].folded),
        (Some(false), Some(true)),
        "{:#?}",
        sketch(&forest)
    );
}

/// A bead reached more than one way down is one piece of work with a line
/// each, and the first line is the one that stands for it. The rest are
/// shut, so the subtree is drawn once however many ways there are into it.
#[test]
fn a_bead_drawn_twice_in_one_tree_rests_open_on_the_first_line_and_shut_on_the_second() {
    let forest = both_lines_drawn();
    let [upper, lower] = copies_of(&forest, "dun-9");

    assert_eq!(
        (forest.lines()[upper].folded, forest.lines()[lower].folded),
        (Some(true), Some(false)),
        "{:#?}",
        sketch(&forest)
    );
}

/// Shut, never absent: the later line is a way into the same subtree, and
/// opening it draws the subtree there too.
#[test]
fn the_second_line_of_a_bead_drawn_twice_opens_onto_the_same_subtree() {
    let mut forest = both_lines_drawn();
    let [_, lower] = copies_of(&forest, "dun-9");
    assert_eq!(
        lines_of(&forest, "dun-9.1").len(),
        1,
        "{:#?}",
        sketch(&forest)
    );

    step_onto(&mut forest, lower);
    forest.apply(Action::ToggleFold);

    assert_eq!(
        lines_of(&forest, "dun-9.1").len(),
        2,
        "{:#?}",
        sketch(&forest)
    );
}

/// `D` lets go of every fold set by hand, so a reader who opened a later
/// line gets the way to it shut again, as `bdi` would have drawn it.
#[test]
fn letting_go_of_the_folds_shuts_a_second_line_a_reader_opened() {
    let mut forest = both_lines_drawn();
    let [_, lower] = copies_of(&forest, "dun-9");
    step_onto(&mut forest, lower);
    forest.apply(Action::ToggleFold);

    forest.apply(Action::RestoreDefault);

    assert_eq!(
        lines_of(&forest, "dun-9").len(),
        1,
        "{:#?}",
        sketch(&forest)
    );
}

/// The one copy of a bead a fresh forest opens is the one furthest down.
#[test]
fn a_fresh_forest_opens_each_beads_deepest_copy() {
    let forest = flatten(four_ways_to_the_agent());

    assert_eq!(
        resting_open(&forest),
        ["bel-1", "bel-1.1", "bel-1.1.3", "bel-1.1.3.1"],
        "{:#?}",
        sketch(&forest)
    );
}

/// The way down to the agent is open even where a bead's own parent hangs
/// beneath it.
#[test]
fn a_bead_whose_parent_hangs_beneath_it_is_still_opened_to() {
    let forest = flatten(alone("dunwich", PARENT_BENEATH, &panes_on(&["cyc-2.3"])));

    assert!(
        !lines_of(&forest, "cyc-2.3").is_empty(),
        "the agent's bead is drawn nowhere: {:#?}",
        sketch(&forest)
    );
}

/// Each bead that earns a fold is opened on one way down, so the same tree
/// draws that bead once. The half off the way chosen stands
/// over the same agent and says so, which is what keeps the fold
/// from hiding one.
#[test]
fn one_way_down_is_opened_and_the_other_half_says_what_it_is_shut_over() {
    let forest = flatten(a_blocker_both_halves_wait_on("dun-1.1"));

    assert_eq!(
        lines_of(&forest, "dun-1").len(),
        1,
        "{:#?}",
        sketch(&forest)
    );
    assert_eq!(
        forest.lines()[lines_of(&forest, "dun-2.1")[0]].folded,
        Some(true),
        "the deepest way down to dun-1 goes through dun-2.1: {:#?}",
        sketch(&forest)
    );
    assert_eq!(
        forest.lines()[lines_of(&forest, "dun-2.2")[0]].folded,
        Some(false),
        "{:#?}",
        sketch(&forest)
    );
    assert_eq!(
        row_of(&forest, "dun-2.2")
            .shut_over
            .as_ref()
            .map(|beneath| beneath.live_agents),
        Some(1),
        "{:#?}",
        sketch(&forest)
    );
}

/// The rule is derived from the snapshot on every refresh rather than
/// written down as folds, so the way it opens follows the agents as they
/// move. Here the agent leaves the bead both halves wait on for one under
/// the half that was resting shut, and the two halves change places.
#[test]
fn the_way_chosen_opens_to_the_agent_wherever_a_refresh_puts_it() {
    let mut forest = flatten(a_blocker_both_halves_wait_on("dun-1.1"));

    forest.refresh(a_blocker_both_halves_wait_on("dun-2.2.1"));

    assert_eq!(
        (
            forest.lines()[lines_of(&forest, "dun-2.1")[0]].folded,
            forest.lines()[lines_of(&forest, "dun-2.2")[0]].folded,
        ),
        (Some(false), Some(true)),
        "{:#?}",
        sketch(&forest)
    );
}

/// A looped tree is drawn. The ways chosen are the longest that skip a link
/// back onto the way down, which is the same cut every walk here makes, so a
/// loop costs a degraded answer rather than no answer.
#[test]
fn a_looped_tree_is_drawn() {
    let forest = flatten(alone("dunwich", LOOPED, &panes_on(&["cyc-1.1"])));

    assert_eq!(
        lines_of(&forest, "cyc-1.1").len(),
        1,
        "{:#?}",
        sketch(&forest)
    );
}

/// A shut line says what it is shut over on every copy of its bead. The
/// copy a reader is looking at is often not the one the walk reached first,
/// and a shut line saying nothing reads as a fold hiding nothing.
#[test]
fn every_line_of_a_bead_drawn_twice_says_what_it_is_shut_over() {
    let forest = flatten(closed_bead_drawn_twice_in_one_tree());
    let [upper, lower] = copies_of(&forest, "dun-4");

    assert_eq!(
        (notes_at(&forest, upper), notes_at(&forest, lower)),
        (
            vec![phrase::unfinished_beneath(1)],
            vec![phrase::unfinished_beneath(1)]
        ),
        "{:#?}",
        sketch(&forest)
    );
}

/// What a bead row says beyond its own fields, on one line.
fn notes_at(forest: &Forest, at: usize) -> Vec<String> {
    match &forest.lines()[at].content {
        Content::Bead(row) => row.notes.clone(),
        content => panic!("line {at} is not a bead row: {content:?}"),
    }
}

/// The tracker is written while the list is being read, so a refresh can
/// land between any two keystrokes. It re-derives the selection from the
/// handle it holds, and must settle on the copy the selection was on
/// rather than on that copy's twin higher up the list.
#[test]
fn a_refresh_between_steps_does_not_pull_the_selection_back_to_a_twin() {
    let panes = panes_on(&["qua-1.2", "wha-2.1"]);
    let mut forest = flatten(overlapping(&panes));
    let drawn = forest.lines().len();

    forest.apply(Action::Move(Motion::FirstRow));
    let mut visited = vec![forest.selected_line()];
    for _ in 1..drawn {
        forest.apply(Action::Move(Motion::NextRow));
        forest.refresh(overlapping(&panes));
        visited.push(forest.selected_line());
    }

    assert_eq!(
        visited,
        (0..drawn).collect::<Vec<usize>>(),
        "{:#?}",
        sketch(&forest)
    );
}
