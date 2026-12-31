//! The edges that cross between projects' answers.

use std::collections::BTreeMap;
#[cfg(feature = "testing")]
use std::sync::Arc;

#[cfg(feature = "testing")]
use crate::model::tree::Nesting;
use crate::model::tree::{Across, Crossing};
#[cfg(feature = "testing")]
use crate::model::types::Bead;
use crate::model::types::Edge;

/// A bead waiting on one in another project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Related {
    pub id: String,
    /// The project whose bead this is.
    pub project: String,
}

/// The edges crossing between projects' answers, read both ways.
///
/// bd reads no edge to another project's bead, so a project's answer never
/// lists a waiter in another project under what a bead blocks. The waiter's
/// own answer names the blocker, and only an id its answer lacks, which
/// exactly one other answer holds, is that other project's bead — the rule
/// the tree uses to hang the blocker beneath it.
pub struct Crossed {
    /// The beads waiting on a bead in another project, by that project and
    /// then the bead's id.
    pub waiting: BTreeMap<String, BTreeMap<String, Vec<Related>>>,
}

/// The edges crossing between `answers`, each project's by its name.
#[cfg(feature = "testing")]
pub fn crossed(answers: &[(&str, &[Arc<Bead>])]) -> Crossed {
    crossed_in(&Across::of(
        answers
            .iter()
            .map(|(project, beads)| (*project, Nesting::of(beads))),
        [],
    ))
}

/// The edges crossing between the answers `across` reads as one.
pub fn crossed_in(across: &Across) -> Crossed {
    #[cfg(test)]
    CROSSINGS.with(|count| count.set(count.get() + 1));

    let mut waiting: BTreeMap<String, BTreeMap<String, Vec<Related>>> = BTreeMap::new();
    for Crossing {
        from: (waiter, bead),
        dependency,
        to: (holder, _),
    } in across.crossing()
    {
        if dependency.edge == Edge::Blocks {
            waiting
                .entry(holder.to_string())
                .or_default()
                .entry(dependency.on.clone())
                .or_default()
                .push(Related {
                    id: bead.id.clone(),
                    project: waiter.to_string(),
                });
        }
    }
    for waiters in waiting.values_mut().flat_map(BTreeMap::values_mut) {
        waiters.sort_by(|a, b| (&a.project, &a.id).cmp(&(&b.project, &b.id)));
    }
    Crossed { waiting }
}

#[cfg(test)]
thread_local! {
    static CROSSINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times this thread has looked for the edges crossing between
/// answers, so a test can say what one read costs.
#[cfg(test)]
pub(crate) fn crossings_on_this_thread() -> usize {
    CROSSINGS.with(std::cell::Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::bd::parse_shared_beads;
    use pretty_assertions::assert_eq;

    fn waiting_among(answers: &[(&str, &str)]) -> BTreeMap<String, BTreeMap<String, Vec<Related>>> {
        let parsed: Vec<(&str, Vec<Arc<Bead>>)> = answers
            .iter()
            .map(|(project, rows)| (*project, parse_shared_beads(rows).expect("the rows parse")))
            .collect();
        let borrowed: Vec<(&str, &[Arc<Bead>])> = parsed
            .iter()
            .map(|(project, beads)| (*project, beads.as_slice()))
            .collect();
        crossed(&borrowed).waiting
    }

    const FERRY_WAITING: &str = r#"[
      {"id":"fer-2","title":"moor the barge","status":"open",
       "dependencies":[{"depends_on_id":"dun-7","type":"blocks"}]}
    ]"#;

    const DUNWICH_WAITED_ON: &str = r#"[
      {"id":"dun-7","title":"the one waited on","status":"open"}
    ]"#;

    /// What ferry's answer names and only dunwich's holds is a bead of
    /// dunwich's, and the bead naming it is listed under it as ferry's.
    #[test]
    fn a_bead_naming_only_another_answers_bead_is_listed_under_that_bead() {
        let waiting = waiting_among(&[("ferry", FERRY_WAITING), ("dunwich", DUNWICH_WAITED_ON)]);

        assert_eq!(
            waiting["dunwich"]["dun-7"],
            vec![Related {
                id: "fer-2".to_string(),
                project: "ferry".to_string(),
            }]
        );
        assert_eq!(waiting.len(), 1, "ferry's bead is waited on by nothing");
    }

    /// Prefixes are uncoordinated: the edge is to the answer's own bead
    /// where it holds one, and to nothing where several others do.
    #[test]
    fn an_id_the_waiters_answer_holds_or_several_others_hold_names_no_other_projects_bead() {
        let ferry_holding_a_dun_7 = r#"[
          {"id":"dun-7","title":"ferry's own","status":"open"},
          {"id":"fer-2","title":"moor the barge","status":"open",
           "dependencies":[{"depends_on_id":"dun-7","type":"blocks"}]}
        ]"#;
        assert_eq!(
            waiting_among(&[
                ("ferry", ferry_holding_a_dun_7),
                ("dunwich", DUNWICH_WAITED_ON)
            ]),
            BTreeMap::new(),
            "ferry holds a dun-7 of its own"
        );
        assert_eq!(
            waiting_among(&[
                ("ferry", FERRY_WAITING),
                ("dunwich", DUNWICH_WAITED_ON),
                ("harbour", DUNWICH_WAITED_ON),
            ]),
            BTreeMap::new(),
            "two answers hold a dun-7, and nothing says which is meant"
        );
    }

    /// An edge written `<project>:<id>` is that project's bead, even where
    /// the waiter's own answer, or a third, holds the same bare id.
    #[test]
    fn an_edge_naming_its_project_lists_the_waiter_under_that_projects_bead() {
        let ferry = r#"[
          {"id":"dun-7","title":"ferry's own","status":"open"},
          {"id":"fer-2","title":"moor the barge","status":"open",
           "dependencies":[{"depends_on_id":"dunwich:dun-7","type":"blocks"}]}
        ]"#;
        let waiting = waiting_among(&[
            ("ferry", ferry),
            ("dunwich", DUNWICH_WAITED_ON),
            ("harbour", DUNWICH_WAITED_ON),
        ]);

        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting["dunwich"]["dun-7"][0].id, "fer-2");
    }

    /// Two edges naming the same bare id in two projects are each held
    /// by the project they name.
    #[test]
    fn edges_naming_one_bare_id_in_two_projects_are_each_held_by_the_one_they_name() {
        let ferry = parse_shared_beads(
            r#"[{"id":"fer-2","title":"moor the barge","status":"open","dependencies":[
              {"depends_on_id":"dunwich:sh-1","type":"blocks"},
              {"depends_on_id":"harbour:sh-1","type":"blocks"}]}]"#,
        )
        .expect("the rows parse");
        let dunwich = parse_shared_beads(r#"[{"id":"sh-1","title":"dun's","status":"open"}]"#)
            .expect("the rows parse");
        let harbour =
            parse_shared_beads(r#"[{"id":"sh-1","title":"harbour's","status":"closed"}]"#)
                .expect("the rows parse");
        let answers: Vec<(&str, &[Arc<Bead>])> = vec![
            ("ferry", &ferry),
            ("dunwich", &dunwich),
            ("harbour", &harbour),
        ];

        let waiting = crossed(&answers).waiting;

        assert_eq!(waiting["dunwich"]["sh-1"][0].id, "fer-2");
        assert_eq!(waiting["harbour"]["sh-1"][0].id, "fer-2");
    }

    /// Every project is asked for the one id its own lacks, and for none of
    /// the others the bead names.
    #[test]
    fn only_an_id_its_own_project_lacks_is_asked_of_every_project() {
        let dunwich = parse_shared_beads(
            r#"[{"id":"dun-1","title":"the root","status":"open"},
                {"id":"dun-2","title":"held here","status":"open"},
                {"id":"dun-1.1","title":"the waiting one","status":"open",
                 "dependencies":[{"depends_on_id":"dun-1","type":"parent-child"},
                                 {"depends_on_id":"dun-2","type":"blocks"},
                                 {"depends_on_id":"fer-1","type":"blocks"}]}]"#,
        )
        .expect("the rows parse");
        let ferry = parse_shared_beads(r#"[{"id":"fer-1","title":"abroad","status":"open"}]"#)
            .expect("the rows parse");
        let nested = [
            ("dunwich", Nesting::of(&dunwich)),
            ("ferry", Nesting::of(&ferry)),
        ];
        let across = Across::of(nested, []);
        crate::model::tree::asked_of_every_project();

        let crossed = crossed_in(&across);

        assert_eq!(crate::model::tree::asked_of_every_project(), ["fer-1"]);
        assert_eq!(crossed.waiting["ferry"]["fer-1"][0].id, "dun-1.1");
    }

    /// An id two projects hold is the named one's where the edge names a
    /// project, and its own project's where it names none.
    #[test]
    fn an_id_its_own_project_holds_crosses_only_where_the_edge_names_another() {
        let waiting_on = |on: &str| {
            let rows = format!(
                r#"[{{"id":"dun-2","title":"held here too","status":"open"}},
                    {{"id":"dun-1","title":"the waiting one","status":"open",
                     "dependencies":[{{"depends_on_id":"{on}","type":"blocks"}},
                                     {{"depends_on_id":"fer-none","type":"blocks"}}]}}]"#
            );
            let dunwich = parse_shared_beads(&rows).expect("the rows parse");
            let ferry = parse_shared_beads(r#"[{"id":"dun-2","title":"abroad","status":"open"}]"#)
                .expect("the rows parse");
            let answers = [("dunwich", &dunwich[..]), ("ferry", &ferry[..])];
            crossed(&answers).waiting.into_keys().collect::<Vec<_>>()
        };

        assert_eq!(waiting_on("dun-2"), Vec::<String>::new());
        assert_eq!(waiting_on("ferry:dun-2"), ["ferry"]);
    }

    /// An edge naming the project it sits in crosses nothing, whatever it
    /// holds.
    #[test]
    fn an_edge_naming_its_own_project_is_not_held_elsewhere() {
        let ferry = parse_shared_beads(
            r#"[{"id":"fer-2","title":"moor the barge","status":"open","dependencies":[
              {"depends_on_id":"ferry:fer-3","type":"blocks"}]},
              {"id":"fer-3","title":"tie the rope","status":"open"}]"#,
        )
        .expect("the rows parse");
        let answers: Vec<(&str, &[Arc<Bead>])> = vec![("ferry", &ferry)];

        assert!(crossed(&answers).waiting.is_empty());
    }

    /// Only a blocks edge says the other bead is waited on.
    #[test]
    fn an_edge_that_is_not_a_blocks_edge_lists_no_waiter_in_another_project() {
        let ferry = r#"[
          {"id":"fer-2","title":"moor the barge","status":"open",
           "dependencies":[{"depends_on_id":"dun-7","type":"relates-to"}]}
        ]"#;

        assert_eq!(
            waiting_among(&[("ferry", ferry), ("dunwich", DUNWICH_WAITED_ON)]),
            BTreeMap::new()
        );
    }
}
