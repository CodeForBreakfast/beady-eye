//! What a beads gate `bdi gates` settles waits on: a pull request for a
//! `gh:pr` gate, an issue for a `gh:issue` gate, a repository's next release
//! for a `gh:release` gate, a workflow run for a `gh:run` gate, its deadline
//! for a `timer` gate, and a bead closing for a `bead` gate.

use std::borrow::Cow;

use crate::model::types::Bead;

/// The repository `gate` names, where it names one.
pub fn repo(gate: &Bead) -> Option<&str> {
    gate.metadata
        .get(REPO)
        .map(String::as_str)
        .filter(|repo| !repo.is_empty())
}

/// `project_repo`, where `gate` waits in it: where it is a gate bd asks gh
/// about and names no repository of its own.
///
/// bd asks gh about such a gate from its project's checkout, and gh takes
/// the checkout's repository, so the project's repository is where it
/// waits.
pub fn its_project_s_repository<'a>(gate: &Bead, project_repo: Option<&'a str>) -> Option<&'a str> {
    let asks_github = gate
        .value("await_type")
        .is_some_and(|awaits| awaits.starts_with(GITHUB));
    project_repo.filter(|_| asks_github && repo(gate).is_none())
}

/// `gate`, naming `project_repo` as its `repo` where it waits in it, as
/// [`its_project_s_repository`] says. A badge keyed on the repository then
/// reads it as it reads one the gate names.
pub fn in_its_project_s_repository<'a>(
    gate: &'a Bead,
    project_repo: Option<&str>,
) -> Cow<'a, Bead> {
    match its_project_s_repository(gate, project_repo) {
        Some(project_repo) => Cow::Owned(naming(gate.clone(), project_repo)),
        None => Cow::Borrowed(gate),
    }
}

/// `gate`, with `repo` in its metadata.
fn naming(mut gate: Bead, repo: &str) -> Bead {
    gate.metadata.insert(REPO.to_string(), repo.to_string());
    gate.metadata_not_strings.remove(REPO);
    gate
}

/// What every `await_type` bd asks gh about starts with.
const GITHUB: &str = "gh:";

/// The metadata key naming the repository a gate waits in.
const REPO: &str = "repo";

/// A repository a gate names, taken apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repository<'a> {
    /// The host, where the gate names one.
    pub host: Option<&'a str>,
    pub owner: &'a str,
    pub name: &'a str,
}

/// `repo` taken apart, where it is `OWNER/REPO` or `HOST/OWNER/REPO`.
pub fn repository(repo: &str) -> Option<Repository<'_>> {
    match repo.split('/').collect::<Vec<_>>()[..] {
        [owner, name] => Some(Repository {
            host: None,
            owner,
            name,
        }),
        [host, owner, name] => Some(Repository {
            host: Some(host),
            owner,
            name,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::bd::parse_beads;

    fn gate(metadata: serde_json::Value) -> Bead {
        let row = serde_json::json!([{
            "id": "ark-g1",
            "title": "Gate: gh:pr",
            "status": "open",
            "issue_type": "gate",
            "await_type": "gh:pr",
            "await_id": "42",
            "metadata": metadata,
        }]);
        parse_beads(&row.to_string())
            .expect("the row parses")
            .remove(0)
    }

    #[test]
    fn a_gate_naming_no_repository_waits_in_its_project_s() {
        for metadata in [serde_json::Value::Null, serde_json::json!({ "repo": "" })] {
            let gate = gate(metadata.clone());

            let named = in_its_project_s_repository(&gate, Some("dunwich/arkham"));

            assert_eq!(repo(&named), Some("dunwich/arkham"), "{metadata}");
            assert_eq!(
                named.value("metadata.repo").as_deref(),
                Some("dunwich/arkham"),
                "a badge keyed on the repo reads it too: {metadata}"
            );
        }
    }

    #[test]
    fn a_gate_naming_its_repository_keeps_it() {
        let gate = gate(serde_json::json!({ "repo": "kadath/ulthar" }));

        let named = in_its_project_s_repository(&gate, Some("dunwich/arkham"));

        assert_eq!(repo(&named), Some("kadath/ulthar"));
    }

    #[test]
    fn a_gate_in_a_project_with_no_repository_names_none() {
        let gate = gate(serde_json::Value::Null);

        assert_eq!(repo(&in_its_project_s_repository(&gate, None)), None);
    }

    #[test]
    fn only_a_gate_gh_is_asked_about_takes_its_project_s_repository() {
        for await_type in ["timer", "bead", "human"] {
            let row = serde_json::json!([{
                "id": "ark-g2",
                "title": "Gate",
                "status": "open",
                "issue_type": "gate",
                "await_type": await_type,
            }]);
            let gate = parse_beads(&row.to_string())
                .expect("the row parses")
                .remove(0);

            let named = in_its_project_s_repository(&gate, Some("dunwich/arkham"));

            assert_eq!(repo(&named), None, "{await_type}");
        }
        for await_type in ["gh:issue", "gh:release", "gh:run"] {
            let row = serde_json::json!([{
                "id": "ark-g3",
                "title": "Gate",
                "status": "open",
                "issue_type": "gate",
                "await_type": await_type,
            }]);
            let gate = parse_beads(&row.to_string())
                .expect("the row parses")
                .remove(0);

            let named = in_its_project_s_repository(&gate, Some("dunwich/arkham"));

            assert_eq!(repo(&named), Some("dunwich/arkham"), "{await_type}");
        }
    }
}
