//! The shared fixtures under `docs/a2ui-fixtures/`, as tests anywhere in the
//! crate read them.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// One fixture: a stored surface and what a viewer does with it.
pub(crate) struct Fixture {
    pub name: String,
    /// The value the bead's surface key holds.
    pub stored: String,
    /// What a viewer does with `stored`, as the fixtures' README says.
    pub expect: Value,
}

impl Fixture {
    /// The id of the bead that stores the surface.
    pub fn bead(&self) -> &str {
        self.expect["bead"]
            .as_str()
            .unwrap_or_else(|| panic!("{} names its bead", self.name))
    }

    /// The text the expectation gives under `key`.
    pub fn text(&self, key: &str) -> &str {
        self.expect[key]
            .as_str()
            .unwrap_or_else(|| panic!("{} gives its {key}", self.name))
    }
}

fn at() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/a2ui-fixtures")
}

/// Every fixture, by name.
pub(crate) fn fixtures() -> Vec<Fixture> {
    let at = at();
    let mut names: Vec<String> = fs::read_dir(&at)
        .expect("the fixtures are there")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            Some(name.strip_suffix(".expect.json")?.to_string())
        })
        .collect();
    names.sort();
    assert!(!names.is_empty(), "no fixtures under {}", at.display());
    names.into_iter().map(|name| read(&at, name)).collect()
}

/// The fixture called `name`.
pub(crate) fn fixture(name: &str) -> Fixture {
    read(&at(), name.to_string())
}

/// The `modal` fixture as stored, with a Button that answers the bead in
/// the Modal's content in place of its caption. A fixture's every Button is
/// pressed from the surface as stored, and one inside a Modal is drawn only
/// once the Modal is open, so this one is the tests' own.
pub(crate) fn modal_holding_a_button() -> String {
    let caption = r#"{"id": "soundings_when", "component": "Text", "variant": "caption", "text": "Taken on the morning tide."}"#;
    let button = r#"{"id": "soundings_when", "component": "Button", "child": "noted_label", "action": {"event": {"name": "noted"}}},
      {"id": "noted_label", "component": "Text", "text": "Noted"}"#;
    let stored = fixture("modal").stored;
    assert!(
        stored.contains(caption),
        "the modal fixture has its caption"
    );
    stored.replace(caption, button)
}

/// The `modal` fixture as stored, with a Button that answers the bead
/// beside the text of the Modal's trigger.
pub(crate) fn modal_triggered_beside_a_button() -> String {
    let link = r#"{"id": "soundings_link", "component": "Text", "text": "See the soundings"}"#;
    let beside = r#"{"id": "soundings_trigger", "component": "Row", "children": ["soundings_link", "noted"]},
      {"id": "soundings_link", "component": "Text", "text": "See the soundings"},
      {"id": "noted", "component": "Button", "child": "noted_label", "action": {"event": {"name": "noted"}}},
      {"id": "noted_label", "component": "Text", "text": "Noted"}"#;
    let stored = fixture("modal").stored;
    assert!(
        stored.contains(link) && stored.contains(r#""trigger": "soundings_link""#),
        "the modal fixture has its trigger"
    );
    stored.replace(link, beside).replace(
        r#""trigger": "soundings_link""#,
        r#""trigger": "soundings_trigger""#,
    )
}

/// The answer or the dismissal's reason `given` for a `press` on the surface a
/// fixture has `stored`, without the lines that hold the inputs and the
/// reader's words, which no viewer here sends yet.
pub(crate) fn without_what_the_reader_gave(stored: &str, press: &Value, given: &str) -> String {
    let surface: Value = serde_json::from_str(stored).expect("a surface is JSON");
    let mut lines: Vec<&str> = given.split('\n').collect();
    let action = press["respond"].is_string().then(|| lines.pop()).flatten();
    let words = press["words"].as_str().unwrap_or_default().trim_end();
    if !words.is_empty() {
        let under_their_heading = words.split('\n').count() + 1;
        lines.truncate(lines.len() - under_their_heading);
    }
    let takes_input = surface["createSurface"]["components"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|component| {
            [
                "CheckBox",
                "ChoicePicker",
                "DateTimeInput",
                "Slider",
                "TextField",
            ]
            .contains(&component["component"].as_str().unwrap_or_default())
                && component["value"]["@path"].is_string()
        });
    if takes_input {
        if let Some(heading) = lines
            .iter()
            .rposition(|line| *line == "The layout as it stands:")
        {
            lines.truncate(heading);
        }
    }
    lines.extend(action);
    lines.join("\n")
}

fn read(at: &Path, name: String) -> Fixture {
    let read = |suffix: &str| {
        fs::read_to_string(at.join(format!("{name}.{suffix}.json")))
            .unwrap_or_else(|e| panic!("{name}.{suffix}.json reads: {e}"))
    };
    Fixture {
        stored: read("surface"),
        expect: serde_json::from_str(&read("expect")).expect("an expectation is JSON"),
        name,
    }
}
