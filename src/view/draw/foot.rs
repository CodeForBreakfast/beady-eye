//! The row at the foot of the screen: the keys and every notice the view
//! carries.

use ratatui::text::Span;

use crate::model::snapshot::{ProviderState, Snapshot};
use crate::view::fitted::{columns, Fitted, GAP};
use crate::view::forest::Spine;
use crate::view::palette;
use crate::view::phrase;
use crate::view::row::WARNING;
use crate::view::{Notice, Said};

/// Everything the status bar has to say, in the order it should give it up.
///
/// All but the last are read off the snapshot behind this frame, and that is
/// the point rather than a convenience: the snapshot is also what `--json`
/// publishes, so a fact the foot draws from it is a fact a consumer of the
/// contract has too, and neither mouth can qualify a run the other does not.
/// What is left standing is this process's own — a channel that would not
/// open, a config that would not reload — which a run that prints one
/// snapshot and exits has neither of.
///
/// Consequence decides the order, not provenance: a provider nobody can
/// reach empties the agent column, which is what the reader came for, so it
/// is the last thing a narrow screen takes away, and a session nobody can
/// reach empties that session's part of it. A guessed project name outranks
/// the standing ones because it is half of every key on the screen, where a
/// channel that would not open costs freshness alone.
///
/// A provider nobody installed says nothing here. The reader has lost
/// nothing — they never had an agent column — and a warning about a program
/// they have never heard of is a warning they cannot act on.
pub(super) fn notices(snapshot: &Snapshot, standing: &[Notice]) -> Vec<Notice> {
    let collected = match snapshot.agents.state {
        ProviderState::Answering | ProviderState::Absent => None,
        ProviderState::NotAnswering => Some(Notice::AgentsUnknown),
    };
    let unanswered = snapshot
        .agents
        .unanswered()
        .map(|session| Notice::SessionUnanswered(session.to_string()));
    // One line however many projects were guessed, because the remedy is one
    // line in a shell profile and saying it per project would say it once and
    // repeat it.
    let guessed =
        (!snapshot.projects_named_without_git.is_empty()).then_some(Notice::ProjectNamedWithoutGit);
    let read_here = (!snapshot.unanswered_by_the_watcher.is_empty())
        .then(|| Notice::UnansweredByTheWatcher(snapshot.unanswered_by_the_watcher.clone()));
    let held = snapshot.watcher_down.then_some(Notice::WatcherDown);

    collected
        .into_iter()
        .chain(unanswered)
        .chain(guessed)
        .chain(read_here)
        .chain(held)
        .chain(standing.iter().cloned())
        .collect()
}

/// The row at the foot of the screen: the keys and every notice the view
/// carries.
///
/// The notices are drawn first and yield last: keys can be rediscovered, and
/// a fact that is silently absent from the one row a reader can neither fold
/// nor scroll away from is a fact they will never learn. Where the screen is
/// too narrow even for those, they yield from the end, so the caller's order
/// is the order they are given up in.
///
/// `keys` is the row of keys and every shorter form of it the caller will
/// stand behind, fullest first. The row says the fullest of them that fits,
/// which is what a notice does with its own words: a caller handing one form
/// has a row that goes whole or not at all, and a caller handing several has
/// one that narrows instead of vanishing.
///
/// How fresh the rows are is not here. It was, while it was one claim about
/// the whole screen; it is now a project's own fact, said beside the
/// project's name where it is exact.
///
/// `said` is what the reader's last keystroke came to, where it came to
/// anything they cannot already see. It is the first thing the row gives up
/// and it goes whole or not at all: half an id names nothing, and the keys
/// were there before the reader pressed anything, so they are never the thing
/// that moves to make room. A write bd refused and comments bd would not read
/// are the exceptions, because the reader has no other way to learn of
/// either: where one does not fit beside the keys it takes their place, and
/// is cut rather than dropped.
///
/// `prompt` is what they have typed into the search prompt, while one is up,
/// and it takes the row for as long as it is there. Nothing else is said
/// beside it: a reader typing is owed their own characters and the column
/// they end at, and one keystroke — Esc, Enter, a click — puts the row back.
///
/// `spine` is the rule opening the fold default where the selection is,
/// and it stands for as long as the reader leaves it in force. It is said
/// where the answer is said, and an answer takes the place while it is up:
/// both are the screen telling the reader what is so, the answer is the
/// newer of the two, and a rule they set is still in force a keystroke
/// later.
///
/// `focused` is whether the forest is drawn from the beads the reader
/// focused. It is the whole screen's, so it is said here once, beside the
/// rule and under the same answer.
///
/// `width` is what this row will be drawn into. Choosing which words to say
/// is a different job from cutting the words chosen, and only the first of
/// them belongs here.
///
/// Nothing here knows what produced a notice. That is the point: a snapshot
/// and this process both reach the screen through the same list, and the next
/// thing that has something to say joins them by being one.
pub(super) fn status_bar(
    notices: &[Notice],
    said: Option<&Said>,
    prompt: Option<String>,
    keys: &[String],
    spine: Spine,
    focused: bool,
    width: usize,
) -> Fitted {
    if let Some(prompted) = prompt {
        return Fitted::new(vec![Span::raw(prompted)], Vec::new(), Vec::new());
    }

    let answer: Vec<Span<'static>> = said
        .map(phrase::said)
        .or_else(|| in_force(spine, focused))
        .map(Span::raw)
        .into_iter()
        .collect();
    let refused = matches!(
        said,
        Some(Said::NotWritten { .. } | Said::CommentsNotRead(_) | Said::NotFocused { .. })
    );
    let crowded =
        |room: usize| columns(&answer) + GAP + columns(&[Span::raw(fullest(keys, room))]) > room;

    if notices.is_empty() {
        if refused && crowded(width) {
            return Fitted::new(answer, Vec::new(), Vec::new());
        }
        return Fitted::new(vec![Span::raw(fullest(keys, width))], Vec::new(), answer)
            .state_or_nothing();
    }

    let warning = warnings(notices, width);
    let room = width.saturating_sub(columns(&[Span::raw(warning.clone())]) + GAP);
    if refused && crowded(room) {
        return Fitted::new(
            vec![Span::styled(warning, palette::ATTENTION)],
            answer,
            Vec::new(),
        );
    }
    Fitted::new(
        vec![Span::styled(warning, palette::ATTENTION)],
        answer,
        vec![Span::raw(fullest(keys, room))],
    )
    .title_or_nothing()
    .state_or_nothing()
}

/// What the reader has put in force over the whole screen, where they have
/// put anything there.
fn in_force(spine: Spine, focused: bool) -> Option<String> {
    let said: Vec<&str> = focused
        .then(phrase::focused)
        .into_iter()
        .chain((spine != Spine::default()).then(|| phrase::spine(spine)))
        .collect();
    (!said.is_empty()).then(|| said.join(" · "))
}

/// The fullest of `forms` that `room` holds, or the shortest of them where it
/// holds none — which the row then gives up whole, since half a key name
/// presses nothing.
fn fullest(forms: &[String], room: usize) -> String {
    forms
        .iter()
        .find(|form| columns(&[Span::raw((*form).clone())]) <= room)
        .or_else(|| forms.last())
        .cloned()
        .unwrap_or_default()
}

/// Every notice the foot carries, in the fullest words that let all of them
/// still be said.
///
/// Words are given up before facts are, and from the end, which is the order
/// the notices themselves are given up in: the notice the caller put first
/// keeps its full phrase longest, because it is the one that costs the reader
/// most. Neither phrase fits in full on a forty-column screen, so there they
/// all speak briefly and all of them are still there.
///
/// Being cut is the one thing a notice must not be. The mark a cut leaves is
/// the mark any long line gets, so a severed warning reads as a sentence that
/// ran out of room rather than as a fact the reader has lost — and a foot with
/// two notices on it can be cut before the second one has begun.
fn warnings(notices: &[Notice], width: usize) -> String {
    let mut words = notices.iter().map(phrase::notice).collect::<Vec<_>>();

    for (at, notice) in notices.iter().enumerate().rev() {
        if columns(&[Span::raw(marked(&words))]) <= width {
            break;
        }
        words[at] = phrase::brief_notice(notice);
    }

    marked(&words)
}

/// The notices as one run of text, each behind the mark that says it is a
/// warning and clear of the one before it.
fn marked(words: &[String]) -> String {
    words
        .iter()
        .map(|said| format!("{WARNING} {said}"))
        .collect::<Vec<_>>()
        .join(&" ".repeat(GAP))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    use crate::collect::bd::Write;
    use crate::collect::hc;
    use crate::collect::run::{FailureKind, RunFailure};
    use crate::config::Scope;
    use crate::model::join::BeadKey;
    use crate::model::snapshot::{a_provider, Filter, ProviderState as State, A_PROVIDER};
    use crate::model::types::PaneKey;
    use crate::view::draw::tests::*;
    use crate::view::Action;

    /// A frame's snapshot with the provider a test is about and nothing else
    /// to say.
    fn behind_a_frame(agents: crate::model::snapshot::AgentProvider) -> Snapshot {
        Snapshot {
            agents,
            ..nothing_to_qualify()
        }
    }

    /// A snapshot from a run in which everything answered and no name was
    /// guessed — the state every notice here is measured against.
    fn nothing_to_qualify() -> Snapshot {
        Snapshot::awaiting(
            Vec::new(),
            Vec::new(),
            A_PROVIDER,
            Scope::Everything,
            Filter::LiveAgents,
            "2026-08-30T12:00:00Z".parse().expect("the instant parses"),
        )
    }

    /// A guessed project name is the snapshot's to report, and the same field
    /// `--json` publishes is what the foot reads: one fact, so a screen and a
    /// printed snapshot of the same moment cannot disagree about it.
    #[test]
    fn a_project_named_without_git_is_said_at_the_foot_from_the_snapshot() {
        let guessed = Snapshot {
            projects_named_without_git: vec!["dunwich".to_string()],
            ..nothing_to_qualify()
        };

        assert_eq!(
            notices(&guessed, &[]),
            vec![Notice::ProjectNamedWithoutGit],
            "the foot did not read the guess off the snapshot"
        );
        assert_eq!(
            notices(&nothing_to_qualify(), &[]),
            Vec::new(),
            "a run that guessed no name was warned about one"
        );
    }

    /// Two projects guessed is still one remedy — a line in a shell profile —
    /// so the foot says it once rather than once per project.
    #[test]
    fn several_guessed_names_are_one_notice() {
        let guessed = Snapshot {
            projects_named_without_git: vec!["dunwich".to_string(), "ferry".to_string()],
            ..nothing_to_qualify()
        };

        assert_eq!(notices(&guessed, &[]), vec![Notice::ProjectNamedWithoutGit]);
    }

    /// A guessed name costs the reader more than a channel that would not
    /// open — it is half of every key on the screen — so a narrowing foot
    /// gives up the channel first.
    #[test]
    fn a_guessed_name_outranks_what_this_process_settled() {
        let guessed = Snapshot {
            projects_named_without_git: vec!["dunwich".to_string()],
            ..behind_a_frame(a_provider(State::NotAnswering))
        };

        assert_eq!(
            notices(&guessed, &[Notice::NoInboundChannel]),
            vec![
                Notice::AgentsUnknown,
                Notice::ProjectNamedWithoutGit,
                Notice::NoInboundChannel
            ]
        );
    }

    /// One notice however many projects the watcher left to this run, naming
    /// them all, and given up before a guessed name, which is half of every
    /// key, and after the channel that costs every project its freshness.
    #[test]
    fn the_projects_a_watcher_does_not_answer_for_are_said_in_one_notice() {
        let read_here = Snapshot {
            projects_named_without_git: vec!["dunwich".to_string()],
            unanswered_by_the_watcher: vec!["dunwich".to_string(), "ferry".to_string()],
            ..nothing_to_qualify()
        };

        assert_eq!(
            notices(&read_here, &[Notice::NoInboundChannel]),
            vec![
                Notice::ProjectNamedWithoutGit,
                Notice::UnansweredByTheWatcher(vec!["dunwich".to_string(), "ferry".to_string()]),
                Notice::NoInboundChannel,
            ]
        );
    }

    /// What every project draws while it is held is the watcher's last word,
    /// ageing with nothing new behind it. Given up after a guessed name and
    /// before the channel, which costs freshness alone too.
    #[test]
    fn a_watcher_that_has_gone_is_said_to_be_down() {
        let held = Snapshot {
            projects_named_without_git: vec!["dunwich".to_string()],
            watcher_down: true,
            ..nothing_to_qualify()
        };

        assert_eq!(
            notices(&held, &[Notice::NoInboundChannel]),
            vec![
                Notice::ProjectNamedWithoutGit,
                Notice::WatcherDown,
                Notice::NoInboundChannel,
            ]
        );
    }

    #[test]
    fn a_watcher_answering_every_project_says_nothing() {
        assert_eq!(notices(&nothing_to_qualify(), &[]), vec![]);
    }

    // ---- the key bar -----------------------------------------------------

    /// What the row says is the loop's to decide; the foot's job is to put it
    /// on screen whole where there is room for it.
    #[test]
    fn the_foot_of_the_screen_shows_the_keys_it_is_handed() {
        let drawn = Painted::of(
            status_bar(&[], None, None, &a_key_row(), Spine::default(), false, 60),
            60,
            1,
        )
        .rows();

        assert!(drawn[0].starts_with(A_KEY_ROW), "{drawn:?}");
    }

    /// The bead this row was built for: a `bdi` that could not open its
    /// inbound socket is told nothing when a project changes, so what is on
    /// screen is only as fresh as the last poll. Nothing above the foot could
    /// show that — no row is wrong — so the foot is the only place it can go.
    #[test]
    fn a_bdi_nothing_can_reach_says_so_for_the_life_of_the_session() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::NoInboundChannel],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                90,
            ),
            90,
            1,
        )
        .rows();

        says(
            &drawn[0],
            "bdi cannot hear about changes · every project is polled instead",
        );
    }

    /// Two notices are two facts and the reader needs both: neither one
    /// implies the other, and a foot that showed only the first would leave
    /// the second unsaid for the whole session.
    #[test]
    fn a_foot_with_room_says_every_notice_it_is_given() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown, Notice::NoInboundChannel],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                200,
            ),
            200,
            1,
        )
        .rows();

        for words in [
            "no herdr session · agents are not shown",
            "bdi cannot hear about changes · every project is polled instead",
        ] {
            says(&drawn[0], words);
        }
    }

    /// The order the caller gives is the order the foot gives up, so a screen
    /// with room for one full phrase keeps it for the notice that costs the
    /// reader most. What the other gives up is its words, not its place.
    #[test]
    fn a_narrow_foot_gives_up_the_last_notices_words_first() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown, Notice::NoInboundChannel],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                80,
            ),
            80,
            1,
        )
        .rows();

        says(&drawn[0], "no herdr session · agents are not shown");
        says(&drawn[0], "polling for changes");
    }

    /// The bead window's row as the loop hands it to the foot: the forms it
    /// will stand behind, each one the last key of the one before taken off.
    fn a_row_that_can_say_less() -> Vec<String> {
        [
            "Esc back   ? keys   Tab related   y id",
            "Esc back   ? keys   Tab related",
            "Esc back   ? keys",
            "Esc back",
        ]
        .iter()
        .map(|form| (*form).to_string())
        .collect()
    }

    /// The bead this was written for. A window holding four fifths of the
    /// screen leaves the reader nothing to look at, so the row that says how
    /// to leave it must not be what a notice takes away. A machine with no
    /// herdr raises this notice on every frame.
    #[test]
    fn a_row_that_can_say_less_says_less_rather_than_going() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown],
                None,
                None,
                &a_row_that_can_say_less(),
                Spine::default(),
                false,
                67,
            ),
            67,
            1,
        )
        .rows();

        assert!(
            drawn[0].trim_end().ends_with("Esc back   ? keys"),
            "{drawn:?}"
        );
    }

    /// Giving up keys is not cutting them: a row narrowed to its last form
    /// and still too wide for the columns left goes whole, like any other.
    #[test]
    fn a_row_too_narrow_for_even_its_shortest_form_draws_none_of_it() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown],
                None,
                None,
                &a_row_that_can_say_less(),
                Spine::default(),
                false,
                47,
            ),
            47,
            1,
        )
        .rows();

        assert_eq!(
            drawn[0].trim_end(),
            "\u{26a0} no herdr session \u{b7} agents are not shown"
        );
    }

    // ---- what the reader just copied ---------------------------------------

    /// The keys stay where they are and the id joins them: a reader looking
    /// for the legend must not find it moved by a key they pressed a moment
    /// ago.
    #[test]
    fn a_copied_id_is_said_after_the_keys_where_nothing_is_wrong() {
        let drawn = Painted::of(
            status_bar(
                &[],
                Some(&Said::Copied("grv-1".to_string())),
                None,
                &a_key_row(),
                Spine::default(),
                false,
                80,
            ),
            80,
            1,
        )
        .rows();

        assert!(drawn[0].starts_with(A_KEY_ROW), "{drawn:?}");
        assert!(drawn[0].trim_end().ends_with("copied grv-1"), "{drawn:?}");
    }

    /// Beside a notice the keys keep their place at the end of the row, and
    /// the id goes between.
    #[test]
    fn a_copied_id_is_said_between_a_notice_and_the_keys() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown],
                Some(&Said::Copied("grv-1".to_string())),
                None,
                &a_key_row(),
                Spine::default(),
                false,
                120,
            ),
            120,
            1,
        )
        .rows();

        assert_eq!(
            drawn[0].trim_end(),
            format!(
                "⚠ no herdr session · agents are not shown  copied grv-1{}{A_KEY_ROW}",
                " ".repeat(120 - 41 - 2 - 12 - A_KEY_ROW.chars().count())
            )
        );
    }

    /// Half an id pastes as nothing anyone asked for, so a row with no room
    /// for the whole of it says none of it — and keeps the keys, which were
    /// there before the reader pressed anything.
    #[test]
    fn a_copied_id_the_row_has_no_room_for_is_dropped_whole_and_the_keys_stay() {
        let drawn = Painted::of(
            status_bar(
                &[],
                Some(&Said::Copied("grv-1".to_string())),
                None,
                &a_key_row(),
                Spine::default(),
                false,
                50,
            ),
            50,
            1,
        )
        .rows();

        assert_eq!(drawn[0].trim_end(), A_KEY_ROW);
    }

    // ---- a write bd refused -----------------------------------------------

    fn refused() -> Said {
        Said::NotWritten {
            bead: BeadKey {
                project: "arkham".to_string(),
                id: "ark-1".to_string(),
            },
            write: Write::Close,
            why: "ark-1 is already closed".to_string(),
        }
    }

    /// A refusal is the answer to a key the reader pressed, and the keys
    /// were there before it, so where the two do not fit together the
    /// refusal has the row.
    #[test]
    fn a_refusal_with_no_room_beside_the_keys_takes_the_foot() {
        let drawn = Painted::of(
            status_bar(
                &[],
                Some(&refused()),
                None,
                &a_key_row(),
                Spine::default(),
                false,
                80,
            ),
            80,
            1,
        )
        .rows();

        assert_eq!(
            drawn[0].trim_end(),
            "arkham · ark-1 · not closed: ark-1 is already closed"
        );
    }

    #[test]
    fn a_focus_refused_with_no_room_beside_the_keys_takes_the_foot() {
        let not_focused = Said::NotFocused {
            pane: PaneKey {
                session: hc::SESSION.to_string(),
                id: "t7".to_string(),
            },
            why: RunFailure {
                kind: FailureKind::NoWindow,
                ..RunFailure::not_installed("herdr-app", "not there")
            },
        };

        let drawn = Painted::of(
            status_bar(
                &[],
                Some(&not_focused),
                None,
                &a_key_row(),
                Spine::default(),
                false,
                80,
            ),
            80,
            1,
        )
        .rows();

        assert_eq!(drawn[0].trim_end(), phrase::said(&not_focused));
    }

    /// Beside a notice the refusal keeps what the notice leaves it, cut
    /// rather than gone, since its head already names the bead and the write.
    #[test]
    fn a_refusal_beside_a_notice_is_cut_rather_than_dropped() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown],
                Some(&refused()),
                None,
                &a_key_row(),
                Spine::default(),
                false,
                80,
            ),
            80,
            1,
        )
        .rows();

        assert!(
            drawn[0].starts_with(
                "⚠ no herdr session · agents are not shown  arkham · ark-1 · not clos"
            ),
            "{drawn:?}"
        );
    }

    // ---- how fresh the screen is ------------------------------------------

    /// `bdi-7ao.27`: the foot spoke for every project at once, so a refresh
    /// naming one project said the whole screen was being read, and a
    /// resting foot had to quote the oldest read on it to stay true. It is a
    /// project's own fact and it is now said on the project's own line.
    #[test]
    fn the_foot_says_nothing_about_how_fresh_the_rows_above_it_are() {
        let forest = opened(&snapshot(
            vec![grove(1)],
            Vec::new(),
            ProviderState::Answering,
        ));

        let foot = frame_of(&forest, 74, 4).rows().remove(3);

        assert_eq!(foot.trim_end(), A_KEY_ROW);
    }

    #[test]
    fn the_narrowest_screen_still_says_the_view_is_polled() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown, Notice::NoInboundChannel],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                40,
            ),
            40,
            1,
        )
        .rows();

        assert_eq!(drawn[0], "⚠ agents unknown  ⚠ polling for changes ");
    }

    /// A second `bdi` on a machine whose herdr is well: one notice, and in
    /// full it is wider than a side-by-side pane. The words a cut took were
    /// the ones that say what it costs the reader, because a cut takes the
    /// end.
    #[test]
    fn a_lone_notice_too_wide_for_the_row_is_said_briefly() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::NoInboundChannel],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                60,
            ),
            60,
            1,
        )
        .rows();

        assert!(drawn[0].starts_with("⚠ polling for changes"), "{drawn:?}");
    }

    /// A notice is drawn in the colour that asks to be looked at, and saying
    /// it in fewer words does not make it something else.
    #[test]
    fn a_notice_said_briefly_is_still_painted_as_a_warning() {
        let painted = Painted::of(
            status_bar(
                &[Notice::NoInboundChannel],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                60,
            ),
            60,
            1,
        )
        .row(0);

        assert!(
            painted
                .iter()
                .any(|run| run.said.contains("polling for changes")
                    && run.style.fg == palette::ATTENTION.fg),
            "{painted:?}"
        );
    }

    /// `bdi-7ao.61`: measured on this machine, a `bdi` refused the socket
    /// drew *nothing can tell bdi a project changed · every project is polled
    /// instead* for an hour while a finished mutation run held the socket,
    /// and there was no way to learn that from the screen. The cause is what
    /// was missing, and it is the only one of the three a reader can put
    /// right.
    #[test]
    fn a_socket_another_bdi_holds_says_that_rather_than_only_what_it_cost() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AnotherBdiHadTheInboundChannel],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                100,
            ),
            100,
            1,
        )
        .rows();

        says(
            &drawn[0],
            "another bdi is already watching for changes · every project is polled instead",
        );
    }

    /// The cause is the half a reader can act on, so it survives the width
    /// that takes the words around it. A brief notice that gave it up would
    /// say no more than the notice this bead replaced.
    #[test]
    fn the_narrowest_screen_still_says_another_bdi_took_the_channel() {
        let drawn = Painted::of(
            status_bar(
                &[
                    Notice::AgentsUnknown,
                    Notice::AnotherBdiHadTheInboundChannel,
                ],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                40,
            ),
            40,
            1,
        )
        .rows();

        assert_eq!(
            drawn[0].trim_end(),
            "⚠ agents unknown  ⚠ another bdi running"
        );
    }

    /// A notice nobody looks at is a notice nobody has, and this one is
    /// asking the reader to go and close something.
    #[test]
    fn a_socket_another_bdi_holds_is_painted_as_a_warning() {
        let painted = Painted::of(
            status_bar(
                &[Notice::AnotherBdiHadTheInboundChannel],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                100,
            ),
            100,
            1,
        )
        .row(0);

        assert!(
            painted.iter().any(
                |run| run.said.contains("another bdi") && run.style.fg == palette::ATTENTION.fg
            ),
            "{painted:?}"
        );
    }

    // ---- which rule opens the spine ----------------------------------------

    /// The rule the forest starts under is the screen a reader opens `bdi` on
    /// and has pressed nothing to get. There is nothing they asked for to
    /// account for, so the foot accounts for nothing and the row stays the
    /// keys.
    #[test]
    fn the_rule_the_forest_starts_under_is_not_named() {
        let drawn = Painted::of(
            status_bar(&[], None, None, &a_key_row(), Spine::default(), false, 100),
            100,
            1,
        )
        .rows();

        assert_eq!(drawn[0].trim_end(), A_KEY_ROW);
    }

    /// A one-copy rule draws a bead in one of the places it stands and rests
    /// the others shut. That screen lasts for as long as the reader leaves
    /// the rule in force, so what accounts for it stands on the row rather
    /// than passing like an answer.
    #[test]
    fn a_rule_the_reader_put_in_force_is_said_at_the_foot() {
        let drawn = Painted::of(
            status_bar(&[], None, None, &a_key_row(), Spine::Shallowest, false, 100),
            100,
            1,
        )
        .rows();

        assert!(drawn[0].starts_with(A_KEY_ROW), "{drawn:?}");
        says(&drawn[0], "opening the shallowest copy of each bead");
    }

    /// The foot reads the rule off the forest rather than being handed one,
    /// so the words on the row are the rule the screen above them was drawn
    /// under.
    #[test]
    fn the_foot_names_the_rule_the_forest_was_drawn_under() {
        let mut forest = opened(&snapshot(
            vec![grove(1)],
            Vec::new(),
            ProviderState::Answering,
        ));
        forest.apply(Action::CycleSpineForest);

        let foot = frame_of(&forest, 100, 4).rows().remove(3);

        says(&foot, phrase::spine(forest.spine()));
    }

    /// Every rule a reader can reach accounts for its own screen. Two of them
    /// sharing an account would leave a reader who cycled between them with
    /// nothing on the row to tell which one they had stopped on.
    #[test]
    fn each_rule_the_reader_can_reach_is_named_in_its_own_words() {
        let mut said: Vec<&str> = Vec::new();
        let reachable = Spine::EVERY
            .iter()
            .copied()
            .filter(|rule| *rule != Spine::default());
        for rule in reachable {
            let words = phrase::spine(rule);
            let drawn = Painted::of(
                status_bar(&[], None, None, &a_key_row(), rule, false, 100),
                100,
                1,
            )
            .rows();

            says(&drawn[0], words);
            said.push(words);
        }

        let every = said.len();
        said.sort_unstable();
        said.dedup();
        assert_eq!(said.len(), every, "two rules share an account: {said:?}");
    }

    /// A focused forest is the whole screen's, so the foot says so, beside a
    /// rule in force rather than in its place: the reader put both there.
    #[test]
    fn a_focused_forest_is_said_at_the_foot_beside_any_rule() {
        let row = |spine| {
            Painted::of(
                status_bar(&[], None, None, &a_key_row(), spine, true, 120),
                120,
                1,
            )
            .rows()
            .remove(0)
        };

        assert!(
            row(Spine::default())
                .trim_end()
                .ends_with("  showing focused beads"),
            "{:?}",
            row(Spine::default())
        );
        assert!(
            row(Spine::Shallowest)
                .trim_end()
                .ends_with("  showing focused beads · opening the shallowest copy of each bead"),
            "{:?}",
            row(Spine::Shallowest)
        );
    }

    /// Both the answer and the rule are the screen telling the reader what is
    /// so, and the answer is the newer of the two. The rule is still in force
    /// underneath it and comes back with the reader's next key.
    #[test]
    fn what_a_keystroke_came_to_takes_the_rules_place_while_it_is_up() {
        let drawn = Painted::of(
            status_bar(
                &[],
                Some(&Said::Copied("dun-1".to_string())),
                None,
                &a_key_row(),
                Spine::Shallowest,
                false,
                100,
            ),
            100,
            1,
        )
        .rows();

        assert!(drawn[0].trim_end().ends_with("copied dun-1"), "{drawn:?}");
        assert!(
            !drawn[0].contains("shallowest"),
            "the rule and the answer were both said: {drawn:?}"
        );
    }

    /// A notice and a rule are two different things: one is what this run
    /// cannot do and the other is what the reader asked for. The notice keeps
    /// the start of the row and the paint that asks to be looked at, the keys
    /// keep the end, and the rule goes between them where nothing is wrong.
    #[test]
    fn a_rule_beside_a_notice_is_said_between_it_and_the_keys() {
        let painted = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown],
                None,
                None,
                &a_key_row(),
                Spine::Shallowest,
                false,
                150,
            ),
            150,
            1,
        );
        let drawn = painted.rows();

        assert_eq!(
            drawn[0].trim_end(),
            format!(
                "⚠ no herdr session · agents are not shown  \
                 opening the shallowest copy of each bead{}{A_KEY_ROW}",
                " ".repeat(150 - 41 - 2 - 40 - A_KEY_ROW.chars().count())
            )
        );
        assert!(
            painted
                .row(0)
                .iter()
                .any(|run| run.said.contains("shallowest") && run.style.fg != palette::ATTENTION.fg),
            "a rule the reader asked for was painted as a warning: {:?}",
            painted.row(0)
        );
    }

    /// Half a sentence about the fold default accounts for nothing, so a row
    /// with no room for the whole of it says none of it — and the keys, which
    /// were there before the reader pressed anything, stay.
    #[test]
    fn a_rule_the_row_has_no_room_for_is_dropped_whole_and_the_keys_stay() {
        let row = |width: usize| {
            Painted::of(
                status_bar(
                    &[],
                    None,
                    None,
                    &a_key_row(),
                    Spine::Shallowest,
                    false,
                    width,
                ),
                width as u16,
                1,
            )
            .rows()
            .remove(0)
        };
        let rule = "opening the shallowest copy of each bead";
        let fits = A_KEY_ROW.chars().count() + GAP + rule.chars().count();

        assert_eq!(row(fits), format!("{A_KEY_ROW}  {rule}"));
        assert_eq!(row(fits - 1).trim_end(), A_KEY_ROW);
    }

    /// A frame draws what the snapshot behind it found and what the session
    /// settled at startup through one list, and the snapshot's go first
    /// because a herdr nobody can reach empties the agent column.
    #[test]
    fn the_snapshots_notice_outranks_the_sessions() {
        assert_eq!(
            notices(
                &behind_a_frame(a_provider(ProviderState::NotAnswering)),
                &[Notice::NoInboundChannel]
            ),
            vec![Notice::AgentsUnknown, Notice::NoInboundChannel]
        );
    }

    /// A provider nobody installed is not a finding, so it costs the foot
    /// nothing — while a provider that is installed and will not answer costs
    /// it the notice above. The two states put the same empty agent column on
    /// the screen and only one of them is something the reader lost.
    #[test]
    fn a_provider_that_was_never_installed_is_not_warned_about() {
        assert_eq!(
            notices(
                &behind_a_frame(a_provider(ProviderState::Absent)),
                &[Notice::NoInboundChannel]
            ),
            vec![Notice::NoInboundChannel]
        );
        assert_eq!(
            notices(&behind_a_frame(a_provider(ProviderState::Absent)), &[]),
            Vec::new()
        );
    }

    /// A session fact reaches the foot whether or not the collection behind
    /// the frame found anything to say — the two travel by the same road and
    /// neither depends on the other.
    #[test]
    fn a_session_notice_stands_alone_where_the_snapshot_is_well() {
        assert_eq!(
            notices(
                &behind_a_frame(a_provider(ProviderState::Answering)),
                &[Notice::NoInboundChannel]
            ),
            vec![Notice::NoInboundChannel]
        );
    }

    /// A session that will not answer empties its part of the agent column,
    /// so the foot names it, and the sessions that answered say nothing.
    #[test]
    fn a_session_that_will_not_answer_is_named_at_the_foot() {
        use crate::model::snapshot::{Session, SessionState};
        let session = |name: &str, state| Session {
            name: name.to_string(),
            state,
        };
        let mut agents = a_provider(ProviderState::Answering);
        agents.sessions = vec![
            session("default", SessionState::Answering),
            session("standing-agents", SessionState::NotAnswering),
        ];

        assert_eq!(
            notices(&behind_a_frame(agents), &[Notice::NoInboundChannel]),
            vec![
                Notice::SessionUnanswered("standing-agents".to_string()),
                Notice::NoInboundChannel
            ]
        );
    }

    #[test]
    fn a_session_with_nothing_wrong_leaves_the_foot_to_the_keys() {
        assert_eq!(
            notices(&behind_a_frame(a_provider(ProviderState::Answering)), &[]),
            Vec::new()
        );
    }

    /// The bead this was written for. Measured at 60 columns, the foot drew
    /// `Ent…` after the notice: four columns saying a key row exists, which
    /// the reader could already see. Half a key name presses nothing, so a
    /// row that cannot be drawn whole is not drawn.
    #[test]
    fn a_foot_too_narrow_for_the_whole_key_row_draws_none_of_it() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                60,
            ),
            60,
            1,
        )
        .rows();

        assert_eq!(
            drawn[0].trim_end(),
            "⚠ no herdr session · agents are not shown"
        );
    }

    /// On the narrowest screen the brief notice leaves a couple of dozen
    /// columns over, which was room for `Enter focus   a all  …` and nothing
    /// a reader could press.
    #[test]
    fn the_narrowest_screen_draws_no_part_of_the_key_row_beside_a_notice() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown],
                None,
                None,
                &a_key_row(),
                Spine::default(),
                false,
                40,
            ),
            40,
            1,
        )
        .rows();

        assert_eq!(drawn[0].trim_end(), "⚠ agents unknown");
    }

    /// Whole where it fits, and the column under that is the whole difference.
    #[test]
    fn the_key_row_is_drawn_whole_at_the_first_width_that_holds_it() {
        let notice = "⚠ no herdr session · agents are not shown";
        let fits = notice.chars().count() + GAP + A_KEY_ROW.chars().count();
        let row = |width: usize| {
            Painted::of(
                status_bar(
                    &[Notice::AgentsUnknown],
                    None,
                    None,
                    &a_key_row(),
                    Spine::default(),
                    false,
                    width,
                ),
                width as u16,
                1,
            )
            .rows()
            .remove(0)
        };

        assert_eq!(row(fits), format!("{notice}  {A_KEY_ROW}"));
        assert_eq!(row(fits - 1).trim_end(), notice);
    }
}
