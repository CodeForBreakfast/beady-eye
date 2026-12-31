//! The row at the foot of the screen: the keys and every notice the view
//! carries.

use ratatui::text::Span;

use crate::model::snapshot::{ProviderState, Snapshot};
use crate::view::fitted::{columns, Fitted, GAP};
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
/// What is left standing is this process's own — that nothing can tell it a
/// project has changed — which a run that prints one snapshot and exits has
/// no use for.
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
    collected
        .into_iter()
        .chain(unanswered)
        .chain(guessed)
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
/// that moves to make room.
///
/// `prompt` is what they have typed into the search prompt, while one is up,
/// and it takes the row for as long as it is there. Nothing else is said
/// beside it: a reader typing is owed their own characters and the column
/// they end at, and one keystroke — Esc or Enter — puts the row back.
///
/// `focused` is whether the forest is drawn from the bead the reader
/// focused. It is said where the answer is said, and an answer takes the
/// place while it is up: both are the screen telling the reader what is so,
/// and the answer is the newer of the two.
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
    focused: bool,
    width: usize,
) -> Fitted {
    if let Some(prompted) = prompt {
        return Fitted::new(vec![Span::raw(prompted)], Vec::new(), Vec::new());
    }

    let answer: Vec<Span<'static>> = said
        .map(phrase::said)
        .or_else(|| focused.then(|| phrase::focused().to_string()))
        .map(Span::raw)
        .into_iter()
        .collect();
    if notices.is_empty() {
        return Fitted::new(vec![Span::raw(fullest(keys, width))], Vec::new(), answer)
            .state_or_nothing();
    }

    let warning = warnings(notices, width);
    let room = width.saturating_sub(columns(&[Span::raw(warning.clone())]) + GAP);
    Fitted::new(
        vec![Span::styled(warning, palette::ATTENTION)],
        answer,
        vec![Span::raw(fullest(keys, room))],
    )
    .title_or_nothing()
    .state_or_nothing()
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

    use crate::config::Scope;
    use crate::model::join::BeadKey;
    use crate::model::snapshot::{a_provider, Filter, ProviderState as State, A_PROVIDER};

    use crate::view::draw::tests::*;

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

    /// What the row says is the loop's to decide; the foot's job is to put it
    /// on screen whole where there is room for it.
    #[test]
    fn the_foot_of_the_screen_shows_the_keys_it_is_handed() {
        let drawn = Painted::of(status_bar(&[], None, None, &a_key_row(), false, 60), 60, 1).rows();

        assert!(drawn[0].starts_with(A_KEY_ROW), "{drawn:?}");
    }

    /// A `bdi` with no inbound channel is told nothing when a project changes, so what is on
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

    /// Half an id names no bead, so a row with no room
    /// for the whole of it says none of it — and keeps the keys, which were
    /// there before the reader pressed anything.
    #[test]
    fn a_match_the_row_has_no_room_for_is_dropped_whole_and_the_keys_stay() {
        let drawn = Painted::of(
            status_bar(&[], Some(&landed()), None, &a_key_row(), false, 50),
            50,
            1,
        )
        .rows();

        assert_eq!(drawn[0].trim_end(), A_KEY_ROW);
    }

    /// Beside a notice the keys keep their place at the end of the row, and
    /// the match goes between.
    #[test]
    fn a_match_is_said_between_a_notice_and_the_keys() {
        let drawn = Painted::of(
            status_bar(
                &[Notice::AgentsUnknown],
                Some(&landed()),
                None,
                &a_key_row(),
                false,
                140,
            ),
            140,
            1,
        )
        .rows();

        assert_eq!(
            drawn[0].trim_end(),
            format!(
                "⚠ no herdr session · agents are not shown  grove · grv-1 · the only match{}{A_KEY_ROW}",
                " ".repeat(140 - 41 - 2 - 30 - A_KEY_ROW.chars().count())
            )
        );
    }

    /// A search that landed on the one bead it matches.
    fn landed() -> Said {
        Said::Matched {
            key: BeadKey {
                project: "grove".to_string(),
                id: "grv-1".to_string(),
            },
            at: 1,
            of: 1,
        }
    }

    /// The keys stay where they are and the match joins them: a reader looking
    /// for the legend must not find it moved by a key they pressed a moment
    /// ago.
    #[test]
    fn a_match_is_said_after_the_keys_where_nothing_is_wrong() {
        let drawn = Painted::of(
            status_bar(&[], Some(&landed()), None, &a_key_row(), false, 100),
            100,
            1,
        )
        .rows();

        assert!(drawn[0].starts_with(A_KEY_ROW), "{drawn:?}");
        assert!(
            drawn[0]
                .trim_end()
                .ends_with("grove · grv-1 · the only match"),
            "{drawn:?}"
        );
    }

    // ---- how fresh the screen is ------------------------------------------

    /// The foot spoke for every project at once, so a refresh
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

    /// A focused forest is the whole screen's, so the foot says so.
    #[test]
    fn a_focused_forest_is_said_at_the_foot() {
        let drawn =
            Painted::of(status_bar(&[], None, None, &a_key_row(), true, 120), 120, 1).rows();

        assert!(
            drawn[0].trim_end().ends_with("  showing focused beads"),
            "{drawn:?}"
        );
    }

    // ---- which rule opens the spine ----------------------------------------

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
