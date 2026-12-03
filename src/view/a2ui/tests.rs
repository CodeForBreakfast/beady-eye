//! The shared fixtures under `docs/a2ui-fixtures/`, read and drawn as the
//! bead window reads and draws a bead's surface.

use std::fs;
use std::path::PathBuf;

use pretty_assertions::assert_eq;
use serde_json::Value;

use super::drawn::Shown;
use super::{read, Refusal};

struct Fixture {
    name: String,
    stored: String,
    expect: Value,
}

fn fixtures() -> Vec<Fixture> {
    let at = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/a2ui-fixtures");
    let mut names: Vec<String> = fs::read_dir(&at)
        .expect("the fixtures are there")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            Some(name.strip_suffix(".expect.json")?.to_string())
        })
        .collect();
    names.sort();
    assert!(!names.is_empty(), "no fixtures under {}", at.display());
    names
        .into_iter()
        .map(|name| {
            let read = |suffix: &str| {
                fs::read_to_string(at.join(format!("{name}.{suffix}.json")))
                    .unwrap_or_else(|e| panic!("{name}.{suffix}.json reads: {e}"))
            };
            Fixture {
                stored: read("surface"),
                expect: serde_json::from_str(&read("expect")).expect("an expectation is JSON"),
                name,
            }
        })
        .collect()
}

/// The word the fixtures' `because` uses for a refusal.
fn because(refusal: &Refusal) -> &'static str {
    match refusal {
        Refusal::Malformed => "malformed",
        Refusal::Version(_) => "version",
        Refusal::SurfaceId(_) => "surface_id",
        Refusal::Catalog(_) => "catalog",
        Refusal::Component(_) => "component",
        Refusal::AgentFunction(_) => "agent_function",
        Refusal::TooLarge => "too_large",
    }
}

#[test]
fn every_fixture_a_viewer_draws_is_drawn_and_every_other_falls_back_for_its_reason() {
    for fixture in fixtures() {
        let bead = fixture.expect["bead"].as_str().expect("a fixture names its bead");
        let read = read(&fixture.stored, bead);
        if fixture.expect["draws"] == Value::Bool(true) {
            let surface = read.unwrap_or_else(|refusal| {
                panic!("{} is not drawn: {refusal:?}", fixture.name)
            });
            assert!(
                !surface.drawn(80).expect("a fixture is not too large").rows.is_empty(),
                "{} draws no rows",
                fixture.name
            );
        } else {
            let refusal = read.expect_err(&fixture.name);
            assert_eq!(
                because(&refusal),
                fixture.expect["because"],
                "{} falls back for the wrong reason",
                fixture.name
            );
        }
    }
}

#[test]
fn every_text_a_fixture_names_shows_what_it_says() {
    for fixture in fixtures() {
        let Some(texts) = fixture.expect["texts"].as_array() else {
            continue;
        };
        let bead = fixture.expect["bead"].as_str().expect("a fixture names its bead");
        let shown = read(&fixture.stored, bead)
            .expect("a fixture naming texts is drawn")
            .shown();
        for text in texts {
            let wanted = Shown {
                component: text["component"].as_str().expect("names a Text").to_string(),
                item: text["item"].as_u64().map(|item| item as usize),
                text: text["text"].as_str().expect("says its text").to_string(),
            };
            let found = shown
                .iter()
                .find(|shown| shown.component == wanted.component && shown.item == wanted.item);
            assert_eq!(found, Some(&wanted), "in {}", fixture.name);
        }
    }
}

#[test]
fn zz_print_every_drawn_fixture() {
    for fixture in fixtures() {
        let bead = fixture.expect["bead"].as_str().unwrap();
        if let Ok(surface) = read(&fixture.stored, bead) {
            println!("===== {}", fixture.name);
            for row in surface.drawn(60).unwrap().rows {
                let said: String = row.iter().map(|s| s.content.as_ref()).collect();
                println!("|{said}|");
            }
        }
    }
}
