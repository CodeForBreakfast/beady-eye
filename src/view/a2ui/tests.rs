//! The shared fixtures under `docs/a2ui-fixtures/`, read and drawn as the
//! bead window reads and draws a bead's surface.

use pretty_assertions::assert_eq;
use serde_json::{json, Value};

use super::drawn::Shown;
use super::entered::{shown_moment, NotEntered, Operated};
use super::fixtures::{fixtures, Fixture};
use super::picture::{self, Cell, Picture, Pictures};
use super::press::{answer, sent, Answer, Pressed};
use super::{
    above_surface, on_the_page, read, without_surface, Budget, Component, Opened, Pressable,
    Refusal, Surface, Takes, MOST_DRAWN, MOST_WORK,
};
use crate::collect::bd::Write;
use crate::view::palette;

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
        Refusal::Grows => "grows",
    }
}

#[test]
fn every_fixture_a_viewer_draws_is_drawn_and_every_other_falls_back_for_its_reason() {
    for fixture in fixtures() {
        let bead = fixture.expect["bead"]
            .as_str()
            .expect("a fixture names its bead");
        let read = read(&fixture.stored, bead);
        if fixture.expect["draws"] == Value::Bool(true) {
            let surface =
                read.unwrap_or_else(|refusal| panic!("{} is not drawn: {refusal:?}", fixture.name));
            assert!(
                !surface
                    .drawn(80, Takes::NoAnswer)
                    .expect("a fixture is not too large")
                    .rows
                    .is_empty(),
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
fn every_fixture_a_viewer_draws_the_page_draws_and_every_other_it_falls_back_on_for_its_reason() {
    for fixture in fixtures() {
        let bead = fixture.expect["bead"]
            .as_str()
            .expect("a fixture names its bead");
        let checked = on_the_page(&fixture.stored, bead);
        if fixture.expect["draws"] == Value::Bool(true) {
            assert_eq!(checked, Ok(()), "{} is not drawn on the page", fixture.name);
        } else {
            let refusal = checked.expect_err(&fixture.name);
            assert_eq!(
                because(&refusal),
                fixture.expect["because"],
                "{} falls back on the page for the wrong reason",
                fixture.name
            );
        }
    }
}

/// A surface using only the basic catalog's components is drawn in the
/// window and on the page alike, and one using any other falls back on both.
#[test]
fn the_window_and_the_page_draw_every_basic_component_and_no_other() {
    let gauge = json!({"id": "gauge", "component": "Text", "text": "High water"});
    for (component, written) in [
        ("Video", json!({"url": "https://example.com/tide.mp4"})),
        (
            "AudioPlayer",
            json!({"url": "https://example.com/tide.mp3"}),
        ),
        ("Slider", json!({"value": 3, "min": 0, "max": 10})),
        (
            "Tabs",
            json!({"tabs": [{"title": "Tide", "child": "gauge"}]}),
        ),
        ("Modal", json!({"trigger": "gauge", "content": "gauge"})),
    ] {
        let mut root = json!({"id": "root", "component": component});
        root.as_object_mut()
            .expect("an object")
            .extend(written.as_object().expect("an object").clone());
        let surface = stored("ark-7d2", vec![root, gauge.clone()]);
        assert!(
            read(&surface, "ark-7d2").is_ok(),
            "the window draws {component}"
        );
        assert_eq!(on_the_page(&surface, "ark-7d2"), Ok(()), "{component}");
    }
    let surface = stored(
        "ark-7d2",
        vec![
            json!({"id": "root", "component": "Chart", "child": "gauge"}),
            gauge,
        ],
    );
    let other = Some(Refusal::Component("Chart".to_string()));
    assert_eq!(read(&surface, "ark-7d2").err(), other);
    assert_eq!(on_the_page(&surface, "ark-7d2").err(), other);
}

#[test]
fn a_surface_with_no_root_is_malformed_on_the_page() {
    let surface = stored(
        "ark-7d2",
        vec![json!({"id": "gauge", "component": "Text", "text": "High water"})],
    );
    assert_eq!(on_the_page(&surface, "ark-7d2"), Err(Refusal::Malformed));
}

#[test]
fn every_text_a_fixture_names_shows_what_it_says() {
    for fixture in fixtures() {
        let Some(texts) = fixture.expect["texts"].as_array() else {
            continue;
        };
        let bead = fixture.expect["bead"]
            .as_str()
            .expect("a fixture names its bead");
        let shown = read(&fixture.stored, bead)
            .expect("a fixture naming texts is drawn")
            .shown();
        for text in texts {
            let wanted = Shown {
                component: text["component"]
                    .as_str()
                    .expect("names a Text")
                    .to_string(),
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
fn every_description_a_fixture_gives_shows_what_it_says_with_and_without_the_surface() {
    let mut described = 0;
    for fixture in fixtures() {
        let Some(description) = fixture.expect["description"].as_str() else {
            continue;
        };
        described += 1;
        assert_eq!(
            without_surface(description),
            fixture.expect["without_surface"],
            "{} without its surface",
            fixture.name
        );
        if fixture.expect["draws"] == Value::Bool(true) {
            assert_eq!(
                above_surface(description),
                fixture.expect["above_surface"],
                "{} above its surface",
                fixture.name
            );
        }
    }
    assert!(described > 0, "no fixture gives a description");
}

/// `surface` with the input `component` set to `value` by a reader in the
/// bead window: a CheckBox pressed where it does not already hold `value`,
/// each option of a ChoicePicker pressed that takes it to `value`, and a
/// TextField, a DateTimeInput or a Slider given `value` in the entry, as the
/// window shows it.
fn set(surface: Surface, component: &str, value: &Value) -> Surface {
    let input = surface
        .drawn(80, Takes::Answers)
        .expect("the surface is drawn")
        .pressable
        .into_iter()
        .map(|drawn| drawn.pressable)
        .find(|drawn| drawn.id == component)
        .unwrap_or_else(|| panic!("a press reaches {component}"));
    let held = |surface: &Surface, bound: &Value| {
        let path = bound["@path"].as_str().expect("the input is bound");
        surface.model.pointer(path).cloned().unwrap_or(Value::Null)
    };
    let press = |surface: Surface, choice: Option<usize>| {
        let pressed = Pressable {
            choice,
            ..input.clone()
        };
        match surface.operated(&pressed, "2027-03-02T15:00:00Z", "") {
            Operated::Changed(model) => surface.with_model(model),
            other => panic!("pressing {component} gave {other:?}"),
        }
    };
    match surface.components[component].clone() {
        Component::CheckBox { value: bound, .. } => {
            if held(&surface, &bound) == *value {
                surface
            } else {
                press(surface, None)
            }
        }
        Component::ChoicePicker {
            options,
            value: bound,
            ..
        } => {
            let now = |surface: &Surface| held(surface, &bound);
            let place = |wanted: &Value| {
                options
                    .iter()
                    .position(|option| json!(option.value) == *wanted)
                    .unwrap_or_else(|| panic!("{component} offers {wanted}"))
            };
            let wanted = value.as_array().expect("a choice is a list");
            let mut surface = surface;
            for was in now(&surface).as_array().cloned().unwrap_or_default() {
                if !wanted.contains(&was) {
                    surface = press(surface, Some(place(&was)));
                }
            }
            for chosen in wanted {
                let held = now(&surface).as_array().cloned().unwrap_or_default();
                if !held.contains(chosen) {
                    surface = press(surface, Some(place(chosen)));
                }
            }
            assert_eq!(now(&surface), *value, "{component} is chosen");
            surface
        }
        Component::TextField { .. } => {
            let typed = value.as_str().expect("a field takes text");
            let model = surface
                .entered(&input, typed)
                .expect("the field is edited")
                .expect("the text is entered");
            surface.with_model(model)
        }
        Component::DateTimeInput { moment, .. } => {
            let typed = shown_moment(value.as_str().expect("a moment is text"), moment);
            let model = surface
                .entered(&input, &typed)
                .expect("the input is edited")
                .expect("the moment is entered");
            surface.with_model(model)
        }
        Component::Slider { .. } => {
            let typed = value.as_f64().expect("a slider takes a number").to_string();
            let model = surface
                .entered(&input, &typed)
                .expect("the slider is edited")
                .expect("the number is entered");
            surface.with_model(model)
        }
        other => panic!("{component} is no input: {other:?}"),
    }
}

/// The answer `wanted` gives and `found` as the same: every line before the
/// last as text, and the last line's action message as JSON, by value.
fn assert_same_answer(found: &str, wanted: &str, name: &str) {
    let split = |answer: &str| {
        let (said, typed) = answer
            .rsplit_once('\n')
            .unwrap_or_else(|| panic!("{name}'s answer {answer:?} has two lines"));
        let message = typed
            .strip_prefix("a2ui-action: ")
            .unwrap_or_else(|| panic!("{name}'s answer ends with its action: {typed:?}"));
        let message: Value = serde_json::from_str(message).expect("the action message is JSON");
        (said.to_string(), message)
    };
    assert_eq!(split(found), split(wanted), "{name}'s answer");
}

/// Each press a fixture names, made on the surface as stored with the inputs
/// it sets, does what the fixture says: answers the bead with the respond or
/// the dismiss write, opens a link, or is disabled by the checks that fail.
#[test]
fn every_press_a_fixture_names_does_what_it_says() {
    let mut pressed = 0;
    for fixture in fixtures() {
        let Some(presses) = fixture.expect["presses"].as_array() else {
            continue;
        };
        for press in presses {
            pressed += 1;
            let surface = with_its_inputs_set(&fixture, press);
            let button = press["press"].as_str().expect("names a Button");
            let at = press["at"].as_str().expect("gives its time");
            let name = format!("{} pressing {button} at {at}", fixture.name);
            let words = press["words"].as_str().unwrap_or_default();
            match surface.press(&instance(&surface, button, &press["item"]), at, words) {
                Pressed::Answers(Answer {
                    write: Write::Respond,
                    given,
                }) => assert_same_answer(
                    &given,
                    press["respond"]
                        .as_str()
                        .unwrap_or_else(|| panic!("{name} responds, against {press}")),
                    &name,
                ),
                Pressed::Answers(Answer {
                    write: Write::Dismiss,
                    given,
                }) => assert_eq!(
                    given,
                    press["dismiss"]
                        .as_object()
                        .unwrap_or_else(|| panic!("{name} dismisses, against {press}"))
                        .get("reason")
                        .map(|reason| reason.as_str().expect("a reason is text"))
                        .unwrap_or_default(),
                    "{name}'s reason"
                ),
                Pressed::Opens(url) => assert_eq!(url, press["opens"], "{name}"),
                Pressed::Disabled(failing) => {
                    assert_eq!(json!(failing), press["disabled"], "{name}");
                }
                other => panic!("{name} gave {other:?}, against {press}"),
            }
        }
    }
    assert!(pressed > 0, "no fixture names a press");
}

/// The surface `fixture` stores, with the inputs `act`, one of its presses or
/// its sends, sets.
fn with_its_inputs_set(fixture: &Fixture, act: &Value) -> Surface {
    let mut surface = read(&fixture.stored, fixture.bead()).expect("a fixture is drawn");
    for setting in act["set"].as_array().into_iter().flatten() {
        let component = setting["component"].as_str().expect("names an input");
        surface = set(surface, component, &setting["value"]);
    }
    surface
}

/// Each Send a fixture names, with the inputs it sets and the words it types,
/// answers the bead with the fixture's plain text.
#[test]
fn every_send_a_fixture_names_answers_with_what_it_says() {
    let mut sends = 0;
    for fixture in fixtures() {
        for (at, send) in fixture.expect["sends"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            sends += 1;
            let surface = with_its_inputs_set(&fixture, send);
            let words = send["words"].as_str().unwrap_or_default();
            assert_eq!(
                sent(words, &surface.inputs()).as_deref(),
                send["respond"].as_str(),
                "{}'s send {at}",
                fixture.name
            );
        }
    }
    assert!(sends > 0, "no fixture names a send");
}

/// A dismissal's reason is one argument to bd, so it gives every input where
/// the whole reason fits in one, and one line in their place where it does not.
/// A response has no such limit.
#[test]
fn a_dismissal_leaves_out_inputs_an_argument_cannot_hold() {
    const LONGEST_ARGUMENT: usize = 128 * 1024 - 1;
    let given = |name: &str, log: &str| {
        let message = json!({
            "version": "1.0",
            "action": {"name": name, "userMessage": "Leave her moored"}
        })
        .to_string();
        let input = format!("- Log (/log): \"{log}\"");
        answer(&message, &[input], "Let it lie.")
            .expect("an action message")
            .given
    };
    let around = given("beads.dismiss", "").len();
    let fits = "x".repeat(LONGEST_ARGUMENT - around);
    let reason = given("beads.dismiss", &fits);
    assert!(reason.contains(&fits), "every input is given");
    assert_eq!(reason.len(), LONGEST_ARGUMENT);

    let longer = format!("{fits}x");
    assert_eq!(
        given("beads.dismiss", &longer),
        "Leave her moored\nThe layout as it stands:\n(its values are too long to send)\n\
         The reader's words:\nLet it lie."
    );
    assert!(given("berth", &longer).contains(&longer));
}

/// A surface answers for itself where it lays out a Button that answers the
/// bead, whether its checks hold or not and wherever it sits: in a tab that
/// is not showing, a closed Modal or a list's item. One that dismisses the
/// bead or opens a link, one nothing reaches from the root and one in a list
/// with no items leave the viewer to offer the answer.
#[test]
fn a_surface_answers_for_itself_where_it_lays_out_a_button_that_answers() {
    let button = |id: &str, action: Value| json!({"id": id, "component": "Button", "child": "label", "action": action});
    let event = |name: &str| json!({"event": {"name": name}});
    let checked = {
        let mut held = button("held", event("moor"));
        held["@checks"] = json!([{
            "condition": {"@call": "required", "args": {"value": {"@path": "/tide"}}},
            "message": "Pick a tide first"
        }]);
        held
    };
    let link =
        json!({"functionCall": {"@call": "openUrl", "args": {"url": "https://tides.example/"}}});
    let cases = [
        ("a Button", vec![button("root", event("moor"))], true),
        (
            "a Button its check disables",
            vec![
                json!({"id": "root", "component": "Column", "children": ["held"]}),
                checked,
            ],
            true,
        ),
        (
            "a Button in a tab that is not showing",
            vec![
                json!({"id": "root", "component": "Tabs", "tabs": [{"title": "Ask", "child": "label"}, {"title": "Answer", "child": "moor"}]}),
                button("moor", event("moor")),
            ],
            true,
        ),
        (
            "a Button in a closed Modal",
            vec![
                json!({"id": "root", "component": "Modal", "trigger": "label", "content": "moor"}),
                button("moor", event("moor")),
            ],
            true,
        ),
        (
            "a Button in a list's item",
            vec![
                json!({"id": "root", "component": "List", "children": {"componentId": "moor", "path": "/berths"}}),
                button("moor", event("moor")),
            ],
            true,
        ),
        (
            "a Button in a list with no items",
            vec![
                json!({"id": "root", "component": "List", "children": {"componentId": "moor", "path": "/tides"}}),
                button("moor", event("moor")),
            ],
            false,
        ),
        (
            "a Button nothing reaches",
            vec![
                json!({"id": "root", "component": "Text", "text": "Moor her?"}),
                button("moor", event("moor")),
            ],
            false,
        ),
        (
            "a Button that dismisses",
            vec![button("root", event("beads.dismiss"))],
            false,
        ),
        (
            "a Button that opens a link",
            vec![button("root", link)],
            false,
        ),
    ];
    for (what, mut components, answers) in cases {
        components.push(json!({"id": "label", "component": "Text", "text": "Moor her"}));
        let stored = stored_with(
            "ark-7d3",
            components,
            json!({"berths": ["north"], "tides": []}),
        );
        let surface = read(&stored, "ark-7d3").unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(surface.answers_for_itself(), answers, "{what}");
    }
}

/// Neither words nor inputs leave a Send nothing to say.
#[test]
fn a_send_of_nothing_is_no_answer() {
    assert_eq!(sent(" \n", &[]), None);
}

/// An input in a tab that is not showing and one in a closed Modal each have
/// their line, where the surface lays them out: a Modal's trigger, then its
/// content. An input bound to no path has none.
#[test]
fn an_input_the_reader_cannot_see_has_its_line() {
    let surface = stored_with(
        "ark-7d3",
        vec![
            json!({"id": "root", "component": "Column", "children": ["berths", "more", "loose"]}),
            json!({"id": "berths", "component": "Tabs", "tabs": [{"title": "North", "child": "north"}, {"title": "South", "child": "south"}]}),
            json!({"id": "north", "component": "CheckBox", "label": "North", "value": {"@path": "/north"}}),
            json!({"id": "south", "component": "CheckBox", "label": " South \n berth ", "value": {"@path": "/south"}}),
            json!({"id": "more", "component": "Modal", "content": "inside", "trigger": "outside"}),
            json!({"id": "inside", "component": "TextField", "label": "Inside", "value": {"@path": "/inside"}}),
            json!({"id": "outside", "component": "TextField", "label": "  ", "value": {"@path": "/outside"}}),
            json!({"id": "loose", "component": "CheckBox", "label": "Loose", "value": true}),
        ],
        json!({"north": true, "inside": "the sill"}),
    );
    let surface = read(&surface, "ark-7d3").expect("it is read");

    assert_eq!(
        surface.inputs(),
        [
            "- North (/north): true",
            "- South berth (/south): null",
            "- /outside: null",
            "- Inside (/inside): \"the sill\"",
        ]
    );
}

/// The instance of the Button `button` a fixture's press names by `item`,
/// its item in the list template around it, or its only instance where it
/// names none. A fixture draws a Button in one list template at most, so its
/// item counts its instances in the order they are drawn.
fn instance(surface: &Surface, button: &str, item: &Value) -> Pressable {
    let nth = item.as_u64().map_or(0, |item| item as usize);
    surface
        .buttons()
        .into_iter()
        .filter(|drawn| drawn.id == button)
        .nth(nth)
        .unwrap_or_else(|| panic!("{button} is drawn {} times", nth + 1))
}

/// A Button inside a list template inside another is pressed as the
/// instance the frame drew, with the context of its own item, though the
/// same place in the inner list draws it in each outer item.
#[test]
fn a_button_in_nested_templates_is_pressed_with_its_own_items_context() {
    let surface = stored_with(
        "ark-7d3",
        vec![
            json!({"id": "root", "component": "List", "children": {"componentId": "harbour", "path": "/harbours"}}),
            json!({"id": "harbour", "component": "Column", "children": {"componentId": "berth", "path": "berths"}}),
            json!({"id": "berth", "component": "Button", "child": "named",
                   "action": {"event": {"name": "moor", "context": {"berth": {"@path": "name"}}}}}),
            json!({"id": "named", "component": "Text", "text": {"@path": "name"}}),
        ],
        json!({"harbours": [{"berths": [{"name": "North"}]}, {"berths": [{"name": "South"}]}]}),
    );
    let surface = read(&surface, "ark-7d3").expect("it is read");
    let drawn = surface.drawn(40, Takes::Answers).expect("it is drawn");

    let moored: Vec<String> = drawn
        .pressable
        .iter()
        .map(|button| {
            let pressable = &button.pressable;
            match surface.press(pressable, "2026-03-02T09:00:00.000Z", "") {
                Pressed::Answers(Answer { given, .. }) => given,
                other => panic!("{pressable:?} gave {other:?}"),
            }
        })
        .collect();

    assert_eq!(moored.len(), 2, "each harbour draws its berth's Button");
    assert!(moored[0].contains(r#""berth":"North""#), "{}", moored[0]);
    assert!(moored[1].contains(r#""berth":"South""#), "{}", moored[1]);
}

/// A Row draws a stretched child again where one drawn after it reaches
/// further, and a Button it holds is still one Button a press reaches.
#[test]
fn a_button_a_row_draws_twice_is_one_button() {
    let surface = stored_with(
        "ark-7d3",
        vec![
            json!({"id": "root", "component": "Row", "align": "stretch", "children": ["moor", "tides"]}),
            json!({"id": "moor", "component": "Column", "justify": "center", "children": ["berth"]}),
            json!({"id": "tides", "component": "Column", "justify": "center", "children": ["ebb", "flood"]}),
            json!({"id": "berth", "component": "Button", "child": "named",
                   "action": {"event": {"name": "moor"}}}),
            json!({"id": "named", "component": "Text", "text": "Moor"}),
            json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
            json!({"id": "flood", "component": "Text", "text": "Flood"}),
        ],
        json!({}),
    );
    let surface = read(&surface, "ark-7d3").expect("it is read");
    let drawn = surface.drawn(40, Takes::Answers).expect("it is drawn");

    let buttons: Vec<&Pressable> = drawn
        .pressable
        .iter()
        .map(|button| &button.pressable)
        .collect();
    assert_eq!(
        buttons,
        [&Pressable {
            id: "berth".to_string(),
            at: vec![0, 0],
            choice: None,
        }]
    );
    assert!(!drawn.pressable[0].spans.is_empty(), "the Button is drawn");
}

/// Two lists can draw one Button component over different data, and a
/// press on each sends its own list's item, because each place it is drawn
/// at is an instance of its own.
#[test]
fn one_button_drawn_by_two_lists_is_pressed_as_the_list_drew_it() {
    let surface = stored_with(
        "ark-7d3",
        vec![
            json!({"id": "root", "component": "Column", "children": ["north", "south"]}),
            json!({"id": "north", "component": "List", "children": {"componentId": "berth", "path": "/north"}}),
            json!({"id": "south", "component": "List", "children": {"componentId": "berth", "path": "/south"}}),
            json!({"id": "berth", "component": "Button", "child": "named",
                   "action": {"event": {"name": "moor", "context": {"berth": {"@path": "name"}}}}}),
            json!({"id": "named", "component": "Text", "text": {"@path": "name"}}),
        ],
        json!({"north": [{"name": "Gull Rock"}], "south": [{"name": "Saltpan"}]}),
    );
    let surface = read(&surface, "ark-7d3").expect("it is read");
    let drawn = surface.drawn(40, Takes::Answers).expect("it is drawn");

    let moored: Vec<String> = drawn
        .pressable
        .iter()
        .map(
            |button| match surface.press(&button.pressable, "2026-03-02T09:00:00.000Z", "") {
                Pressed::Answers(Answer { given, .. }) => given,
                other => panic!("{:?} gave {other:?}", button.pressable),
            },
        )
        .collect();

    assert_eq!(moored.len(), 2, "each list draws its berth's Button");
    assert!(
        moored[0].contains(r#""berth":"Gull Rock""#),
        "{}",
        moored[0]
    );
    assert!(moored[1].contains(r#""berth":"Saltpan""#), "{}", moored[1]);
}

/// A press names a Button by the place it was drawn at, so a press whose
/// place no longer draws that Button, as after the surface changed under the
/// frame, presses nothing.
#[test]
fn a_press_on_a_place_that_draws_another_button_presses_nothing() {
    let surface = stored(
        "ark-7d3",
        vec![
            json!({"id": "root", "component": "Column", "children": ["moor", "cast_off"]}),
            json!({"id": "moor", "component": "Button", "child": "moor_said",
                   "action": {"event": {"name": "moor"}}}),
            json!({"id": "moor_said", "component": "Text", "text": "Moor"}),
            json!({"id": "cast_off", "component": "Button", "child": "cast_off_said",
                   "action": {"event": {"name": "cast_off"}}}),
            json!({"id": "cast_off_said", "component": "Text", "text": "Cast off"}),
        ],
    );
    let surface = read(&surface, "ark-7d3").expect("it is read");
    let pressing =
        |at: &[usize]| surface.press(&a_press_on("moor", at), "2026-03-02T09:00:00.000Z", "");

    assert!(
        matches!(pressing(&[0]), Pressed::Answers(_)),
        "the place it is drawn at"
    );
    assert_eq!(
        pressing(&[1]),
        Pressed::Nothing,
        "where another Button is drawn"
    );
    assert_eq!(
        pressing(&[0, 0]),
        Pressed::Nothing,
        "below where it is drawn"
    );
}

/// What a Button's action sends is resolved as everything else drawn is, so
/// a value in it that does not resolve leaves the surface malformed, and a
/// press on it sends nothing.
#[test]
fn a_button_whose_action_does_not_resolve_is_malformed_and_sends_nothing() {
    let sending = |event: Value| {
        stored(
            "ark-7d3",
            vec![
                json!({"id": "root", "component": "Button", "child": "said", "action": {"event": event}}),
                json!({"id": "said", "component": "Text", "text": "Moor"}),
            ],
        )
    };
    let unplaced = json!({"@call": "@index"});
    for event in [
        json!({"name": "moor", "context": {"berth": unplaced}}),
        json!({"name": "moor", "userMessage": unplaced}),
    ] {
        let stored = sending(event.clone());
        assert_eq!(
            read(&stored, "ark-7d3")
                .and_then(|surface| surface.drawn(40, Takes::Answers))
                .err(),
            Some(Refusal::Malformed),
            "{event}"
        );
        let surface = read(&stored, "ark-7d3").expect("it is read");
        assert_eq!(
            surface.press(&a_press_on("root", &[]), "2026-03-02T09:00:00.000Z", ""),
            Pressed::Nothing,
            "{event}"
        );
    }
}

/// A Button whose child draws nothing has nowhere for the reader to see it,
/// so no press reaches it.
#[test]
fn a_button_that_draws_nothing_is_not_pressable() {
    for variant in ["borderless", "default"] {
        let components = vec![
            json!({"id": "root", "component": "Button", "child": "rule", "variant": variant,
                   "action": {"event": {"name": "moor"}}}),
            json!({"id": "rule", "component": "Divider", "axis": "vertical"}),
        ];
        let drawn = read(&stored("ark-7d3", components), "ark-7d3")
            .and_then(|surface| surface.drawn(40, Takes::Answers))
            .expect("it is drawn");
        assert!(drawn.pressable.is_empty(), "a {variant} Button");
    }
}

/// A Button whose child draws nothing still says why a failing check
/// disables it, as the page does.
#[test]
fn a_button_that_draws_nothing_still_says_its_failing_checks_message() {
    for variant in ["borderless", "default"] {
        let components = vec![
            json!({"id": "root", "component": "Button", "child": "rule", "variant": variant,
                   "action": {"event": {"name": "moor"}},
                   "@checks": [{"condition": {"@call": "required", "args": {"value": {"@path": "/vessel"}}},
                                "message": "Name the vessel"}]}),
            json!({"id": "rule", "component": "Divider", "axis": "vertical"}),
        ];
        let surface = read(&stored("ark-7d3", components), "ark-7d3").expect("it is drawn");
        assert_eq!(
            answering_rows(&surface).last().map(String::as_str),
            Some("Name the vessel"),
            "a {variant} Button"
        );
    }
}

/// Each Button and input a press reaches on the fixture `name`, drawn for a
/// bead that `takes` answers or not, with the text of the spans it is drawn
/// as. Each is drawn in its own colours, where the terminal greys one no
/// press reaches, though a field's placeholder is grey.
fn pressable(name: &str, takes: Takes) -> Vec<(Pressable, String)> {
    let fixture = super::fixtures::fixture(name);
    let drawn = read(&fixture.stored, fixture.bead())
        .and_then(|surface| surface.drawn(60, takes))
        .unwrap_or_else(|refusal| panic!("{name} is not drawn: {refusal:?}"));
    drawn
        .pressable
        .into_iter()
        .map(|button| {
            let spans: Vec<_> = button
                .spans
                .iter()
                .map(|&(row, span)| &drawn.rows[row][span])
                .collect();
            assert!(
                spans
                    .iter()
                    .any(|span| span.style != span.style.patch(palette::QUIET)),
                "{name}: {spans:?}"
            );
            let text = spans.iter().map(|span| span.content.as_ref()).collect();
            (button.pressable, text)
        })
        .collect()
}

/// The Button `id` drawn at the place `at`.
fn a_press_on(id: &str, at: &[usize]) -> Pressable {
    Pressable {
        id: id.to_string(),
        at: at.to_vec(),
        choice: None,
    }
}

/// The option `choice` of the ChoicePicker `id` drawn at the place `at`.
fn a_choice_of(id: &str, at: &[usize], choice: usize) -> Pressable {
    Pressable {
        choice: Some(choice),
        ..a_press_on(id, at)
    }
}

/// On a bead that takes an answer, every Button whose checks hold is one a
/// press reaches, in the order the surface draws them, and each instance a
/// list template draws is one of its own.
#[test]
fn on_a_bead_taking_an_answer_each_button_whose_checks_hold_is_pressable() {
    assert_eq!(
        pressable("layout", Takes::Answers),
        [(a_press_on("noted", &[5]), "[ Noted ]".to_string())]
    );
    assert_eq!(
        pressable("list-template", Takes::Answers),
        [
            (a_press_on("award", &[1, 0, 3]), "[ Award ]".to_string()),
            (a_press_on("award", &[1, 1, 3]), "[ Award ]".to_string()),
        ]
    );
    assert_eq!(
        pressable("dismiss", Takes::Answers),
        [
            (a_press_on("why", &[1]), "Why not? —".to_string()),
            (
                a_press_on("not_ours", &[2, 0]),
                "[ Not ours to dredge ]".to_string()
            ),
            (a_press_on("drop", &[2, 1]), "Drop the question".to_string()),
        ]
    );
    assert_eq!(
        pressable("checks", Takes::Answers),
        [
            (a_press_on("vessel", &[0]), "Vessel: —".to_string()),
            (a_press_on("permit", &[1]), "Permit: MP-0000".to_string()),
            (a_press_on("engine", &[2]), "Engine: —".to_string()),
            (a_press_on("towed", &[3]), "☐ Towed in".to_string()),
            (
                a_press_on("after_dark", &[4]),
                "☐ Arrives after dark".to_string()
            ),
        ],
        "the Button's checks fail, so only the inputs are reached"
    );
}

/// A Button that opens a link writes nothing, so a press reaches it on a
/// bead that takes no answer, where every other Button is greyed.
#[test]
fn on_a_bead_taking_no_answer_only_a_button_opening_a_link_is_pressable() {
    assert_eq!(pressable("layout", Takes::NoAnswer), []);
    assert_eq!(pressable("dismiss", Takes::NoAnswer), []);
    assert_eq!(
        pressable("open-url", Takes::NoAnswer),
        [(a_press_on("chart_link", &[1]), "Open the chart".to_string())]
    );
}

/// The fixture `name`, drawn in `width` columns, a row of text at a time.
fn drawn_fixture(name: &str, width: usize) -> Vec<String> {
    let fixture = fixtures()
        .into_iter()
        .find(|fixture| fixture.name == name)
        .unwrap_or_else(|| panic!("no fixture {name}"));
    let bead = fixture.expect["bead"]
        .as_str()
        .expect("a fixture names its bead");
    read(&fixture.stored, bead)
        .and_then(|surface| surface.drawn(width, Takes::NoAnswer))
        .unwrap_or_else(|refusal| panic!("{name} is not drawn: {refusal:?}"))
        .rows
        .into_iter()
        .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
        .collect()
}

/// Each component draws as rows of its own: a Column holds its children a
/// blank row apart, a Row lays them side by side, a Card boxes its child, a
/// Divider rules across, Text is markdown, and an Image is its description
/// and its URL. A Button is drawn between brackets.
#[test]
fn every_layout_and_display_component_draws_as_rows_of_its_own() {
    assert_eq!(
        drawn_fixture("layout", 60),
        [
            "ⓘ  The silt survey is back.",
            "",
            "────────────────────────────────────────────────────────────",
            "",
            "North berth",
            "",
            "The berth has silted to 1.8 m below chart datum.",
            "",
            "• Dredge before the spring tides",
            "• Leave the south berth for now",
            "",
            "┌──────────────────────────────────────────────────────────┐",
            "│ Survey by the harbour launch                             │",
            "│                                                          │",
            "│ Soundings taken at low water.                            │",
            "└──────────────────────────────────────────────────────────┘",
            "",
            "▣ Depth chart of the north berth",
            "  https://charts.example.org/north-berth.png",
            "",
            "[ Noted ]",
        ]
    );
}

/// A Video and an AudioPlayer draw as an Image without its picture does: a
/// mark, the AudioPlayer's description, and the URL as a link.
#[test]
fn a_video_and_an_audio_player_draw_their_mark_and_their_link() {
    assert_eq!(
        drawn_fixture("media", 60),
        [
            "The dredger's crew left a briefing and a note on the tides.",
            "",
            "▶ https://media.example.org/dredger-briefing.mp4",
            "",
            "♪ The harbour master on the spring tides",
            "  https://media.example.org/tide-note.mp3",
        ]
    );
}

/// A Video draws its poster where the terminal holds the picture, over its
/// link, and asks for the poster where it does not.
#[test]
fn a_video_draws_its_poster_as_an_image_draws_its_picture() {
    let fixture = super::fixtures::fixture("media");
    let surface = read(&fixture.stored, fixture.bead()).expect("the fixture is drawn");
    let poster = "https://media.example.org/dredger-briefing.png";
    assert_eq!(
        surface
            .drawn(60, Takes::NoAnswer)
            .expect("the fixture is drawn")
            .wanted,
        [poster]
    );

    let still = Picture {
        id: 0xBD_0002,
        width: 160,
        height: 80,
    };
    let pictures = Pictures {
        held: [(poster.to_string(), still)].into(),
        cell: Cell::UNSAID,
    };
    let held = surface
        .drawn_with(60, &pictures, Takes::NoAnswer)
        .expect("the fixture is drawn");
    let (columns, rows) = picture::sized(still, 60, Cell::UNSAID);
    let text = |row: &Vec<ratatui::text::Span>| -> String {
        row.iter().map(|span| span.content.as_ref()).collect()
    };
    let video = held
        .rows
        .iter()
        .position(|row| text(row).starts_with("▶"))
        .expect("the Video draws its mark");
    assert_eq!(
        held.rows[video - rows..video]
            .iter()
            .map(text)
            .collect::<Vec<_>>(),
        picture::placeholders(columns, rows)
    );
    assert!(held.wanted.is_empty());
}

/// A Slider shows its label and the value the data model holds, then a bar
/// with the value's place along it between its min and its max.
#[test]
fn a_slider_shows_its_value_and_where_it_lies_along_its_bar() {
    assert_eq!(
        drawn_fixture("slider", 60),
        [
            "Dredge to depth: 2.5",
            "━━━━━━━━━━●──────────",
            "",
            "[ Dredge it ]",
        ]
    );
}

/// A Slider's knob stands where a browser's range puts it: at 0 held to the
/// range where nothing is given, and in the middle for a value that is no
/// number. Its label shows what is given, as the page's does.
#[test]
fn a_slider_places_its_knob_as_a_browsers_range_does() {
    let drawn = |model: Value| {
        drawn_rows(
            &stored_with(
                "ark-7d3",
                vec![
                    json!({"id": "root", "component": "Slider", "label": "Depth",
                    "min": 2, "max": 12, "steps": 10, "value": {"@path": "/depth"}}),
                ],
                model,
            ),
            60,
        )
        .expect("it is drawn")
    };
    assert_eq!(drawn(json!({})), ["Depth: —", "●────────────────────"]);
    assert_eq!(
        drawn(json!({"depth": "deep"})),
        ["Depth: deep", "━━━━━━━━━━●──────────"]
    );
    assert_eq!(
        drawn(json!({"depth": "9.6"})),
        ["Depth: 9.6", "━━━━━━━━━━━━━━━━●────"]
    );
    assert_eq!(
        drawn(json!({"depth": 40})),
        ["Depth: 40", "━━━━━━━━━━━━━━━━━━━━●"]
    );
}

/// On a bead that takes an answer, a press reaches a Slider, and opens the
/// entry asking for a number between its min and its max. Elsewhere it is
/// greyed.
#[test]
fn a_press_on_a_slider_asks_for_a_number_between_its_ends() {
    assert_eq!(
        pressable("slider", Takes::Answers),
        [
            (
                a_press_on("depth", &[0]),
                "Dredge to depth: 2.5━━━━━━━━━━●──────────".to_string()
            ),
            (a_press_on("dredge", &[1]), "[ Dredge it ]".to_string()),
        ]
    );
    assert_eq!(pressable("slider", Takes::NoAnswer), []);
    let fixture = super::fixtures::fixture("slider");
    let surface = read(&fixture.stored, fixture.bead()).expect("the fixture is drawn");
    assert_eq!(
        surface.operated(&a_press_on("depth", &[0]), "2027-03-03T08:00:00Z", ""),
        Operated::Asks {
            asks: "Dredge to depth (1 to 4): ".to_string(),
            holding: "2.5".to_string(),
            obscured: false,
        }
    );
}

/// A Slider takes the number its range would: held between its min and its
/// max, and moved to the nearest of its steps, the higher of two as near.
/// Without steps it moves in ones from its min. Anything but a number
/// changes nothing.
#[test]
fn a_slider_takes_a_number_as_its_range_would() {
    let slider = |steps: Option<u64>, min: f64, max: f64| {
        let mut depth = json!({"id": "root", "component": "Slider", "label": "Depth",
            "min": min, "max": max, "value": {"@path": "/depth"}});
        if let Some(steps) = steps {
            depth["steps"] = json!(steps);
        }
        read(
            &stored_with("ark-7d3", vec![depth], json!({"depth": min})),
            "ark-7d3",
        )
        .expect("it reads")
    };
    let entered = |surface: &Surface, typed: &str| {
        surface
            .entered(&a_press_on("root", &[]), typed)
            .expect("the slider is edited")
            .map(|model| model["depth"].clone())
    };
    let halves = slider(Some(6), 1.0, 4.0);
    assert_eq!(entered(&halves, "3"), Ok(json!(3)));
    assert_eq!(entered(&halves, "3.2"), Ok(json!(3)));
    assert_eq!(entered(&halves, "3.25"), Ok(json!(3.5)));
    assert_eq!(entered(&halves, "9"), Ok(json!(4)));
    assert_eq!(entered(&halves, "-2"), Ok(json!(1)));
    assert_eq!(entered(&halves, "deep"), Err(NotEntered::NotANumber));
    assert_eq!(entered(&halves, ""), Err(NotEntered::NotANumber));

    let tenths = slider(Some(10), 0.0, 1.0);
    assert_eq!(entered(&tenths, "0.3"), Ok(json!(0.3)));
    assert_eq!(entered(&tenths, "0.15"), Ok(json!(0.2)));

    let ninths = slider(Some(9), 0.0, 0.63);
    assert_eq!(entered(&ninths, "0.63"), Ok(json!(0.63)));
    let wide_halves = slider(Some(4), 1e15, 1e15 + 2.0);
    assert_eq!(
        entered(&wide_halves, "1000000000000000.5"),
        Ok(json!(1_000_000_000_000_000.5))
    );
    let finest = slider(Some(1), 0.0, 1.234_567_890_123_456);
    assert_eq!(
        entered(&finest, "1.234567890123456"),
        Ok(json!(1.234_567_890_123_456))
    );

    let ones = slider(None, 0.5, 3.0);
    assert_eq!(entered(&ones, "2"), Ok(json!(2.5)));
    assert_eq!(entered(&ones, "3"), Ok(json!(2.5)));

    let wide = slider(None, 1e15, 1e15 + 10.0);
    assert_eq!(
        entered(&wide, "1000000000000001"),
        Ok(json!(1_000_000_000_000_001_i64))
    );
}

/// A range too wide for a number to measure stays at its min, and its bar
/// draws its knob at the start.
#[test]
fn a_slider_wider_than_a_number_measures_stays_at_its_min() {
    let stored = stored_with(
        "ark-7d3",
        vec![
            json!({"id": "root", "component": "Slider", "label": "Depth",
            "min": -1e308, "max": 1e308, "steps": 3, "value": {"@path": "/depth"}}),
        ],
        json!({"depth": 1e308}),
    );
    assert_eq!(
        drawn_rows(&stored, 60).expect("it is drawn"),
        ["Depth: 1e+308", "●────────────────────"]
    );
    let surface = read(&stored, "ark-7d3").expect("it reads");
    assert_eq!(
        surface
            .entered(&a_press_on("root", &[]), "5")
            .expect("the slider is edited")
            .map(|model| model["depth"].clone()),
        Ok(json!(-1e308))
    );
}

/// The fixture `name` as stored, read for its bead.
fn fixture_surface(name: &str) -> Surface {
    let fixture = super::fixtures::fixture(name);
    read(&fixture.stored, fixture.bead()).unwrap_or_else(|refusal| panic!("{name}: {refusal:?}"))
}

/// The rows `surface` draws in `width` columns for a bead that takes no
/// answer, as text.
fn rows_of(surface: &Surface, width: usize) -> Vec<String> {
    surface
        .drawn(width, Takes::NoAnswer)
        .expect("the surface is drawn")
        .rows
        .iter()
        .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
        .collect()
}

/// `surface` with what a press on `pressable` opens or closes, where it
/// opens or closes anything.
fn opened_by(surface: Surface, pressable: &Pressable) -> Surface {
    match surface.operated(pressable, "2027-03-04T10:00:00Z", "") {
        Operated::Opened(opened) => surface.with_opened(opened),
        other => panic!("pressing {pressable:?} gave {other:?}"),
    }
}

/// Tabs draws its titles side by side, a rule under them that is heavy
/// under the tab it shows, and that tab's child. It shows its first tab
/// until the reader chooses another.
#[test]
fn tabs_draws_its_titles_over_the_tab_it_shows() {
    assert_eq!(
        drawn_fixture("tabs", 60),
        [
            "Two crews tendered for the north berth.",
            "",
            "Saltmarsh Marine  Gull Rock Dredging",
            "━━━━━━━━━━━━━━━━────────────────────",
            "£3,850.50 and one day on site.",
            "",
            "[ Award it ]",
        ]
    );
}

/// Titles too wide to lie side by side take a row each, with a rule under
/// each row.
#[test]
fn tabs_lays_titles_too_wide_for_one_row_on_rows_of_their_own() {
    assert_eq!(
        drawn_fixture("tabs", 24)[3..7],
        [
            "Saltmarsh Marine",
            "━━━━━━━━━━━━━━━━",
            "Gull Rock Dredging",
            "──────────────────",
        ]
    );
}

/// A press reaches each tab's title on any bead, because choosing a tab
/// writes nothing, and a press on one shows its tab.
#[test]
fn a_press_on_a_tabs_title_shows_its_tab_on_any_bead() {
    let tab = |choice| Pressable {
        choice: Some(choice),
        ..a_press_on("tenders", &[1])
    };
    assert_eq!(
        pressable("tabs", Takes::NoAnswer),
        [
            (tab(0), "Saltmarsh Marine".to_string()),
            (tab(1), "Gull Rock Dredging".to_string()),
        ]
    );
    let chosen = opened_by(fixture_surface("tabs"), &tab(1));
    assert_eq!(
        rows_of(&chosen, 60)[2..],
        [
            "Saltmarsh Marine  Gull Rock Dredging",
            "──────────────────━━━━━━━━━━━━━━━━━━",
            "£4,200.00 and three days on site.",
        ]
    );
    let back = opened_by(chosen, &tab(0));
    assert_eq!(rows_of(&back, 60), drawn_fixture("tabs", 60));
}

/// A Button on a tab is pressed where that tab draws it.
#[test]
fn a_button_on_a_tab_is_pressed_where_the_tab_draws_it() {
    let surface = fixture_surface("tabs");
    let award = a_press_on("award", &[1, 0, 1]);
    assert!(
        surface
            .drawn(60, Takes::Answers)
            .expect("it is drawn")
            .pressable
            .iter()
            .any(|drawn| drawn.pressable == award),
        "the Button is drawn at {award:?}"
    );
    assert!(matches!(
        surface.press(&award, "2027-03-04T10:00:00Z", ""),
        Pressed::Answers(_)
    ));
}

/// A press on a Button inside a Modal's trigger takes the Button's action,
/// and a press on the rest of the trigger opens the Modal and sends
/// nothing, as a click on the page does. Tab stands on the Button, then on
/// the rest of the trigger.
#[test]
fn a_modals_trigger_beside_a_button_opens_it_without_the_buttons_action() {
    let fixture = super::fixtures::fixture("modal");
    let surface = read(
        &super::fixtures::modal_triggered_beside_a_button(),
        fixture.bead(),
    )
    .expect("it reads");
    let drawn = surface.drawn(60, Takes::Answers).expect("it is drawn");
    let stops: Vec<(Pressable, String)> = drawn
        .pressable
        .iter()
        .map(|stop| {
            let text = stop
                .spans
                .iter()
                .map(|&(row, span)| drawn.rows[row][span].content.as_ref())
                .collect();
            (stop.pressable.clone(), text)
        })
        .collect();
    let modal = a_press_on("soundings", &[1]);
    assert_eq!(
        stops,
        [
            (a_press_on("noted", &[1, 0, 1]), "[ Noted ]".to_string()),
            (modal.clone(), "See the soundings".to_string()),
        ]
    );
    let open = opened_by(surface, &modal);
    assert!(
        rows_of(&open, 60)
            .iter()
            .any(|row| row.contains("1.8 m below chart datum")),
        "the Modal is open"
    );
}

/// A Row lays out a Tabs and a Modal at the width of what they show,
/// whatever tab the reader chose and however the Modal stands.
#[test]
fn a_row_lays_out_tabs_and_a_modal_as_they_are_opened() {
    let text = |id: &str, text: &str| json!({"id": id, "component": "Text", "text": text});
    let components = vec![
        json!({"id": "root", "component": "Row", "children": ["tenders", "berth"]}),
        json!({"id": "tenders", "component": "Tabs", "tabs": [
            {"title": "Short", "child": "brief"},
            {"title": "Long", "child": "full"},
        ]}),
        text("brief", "Yes."),
        text("full", "Four days on site and a crane hire."),
        json!({"id": "berth", "component": "Modal", "trigger": "north", "content": "depth"}),
        text("north", "North"),
        text("depth", "Silt at two metres."),
    ];
    let surface = read(&stored("ark-7d3", components), "ark-7d3").expect("it reads");
    let tab = Pressable {
        choice: Some(1),
        ..a_press_on("tenders", &[0])
    };
    let opened = opened_by(opened_by(surface, &tab), &a_press_on("berth", &[1]));
    let rows = rows_of(&opened, 60);
    assert!(
        rows.iter()
            .any(|row| row.contains("Four days on site and a crane hire.")
                && row.contains("Silt at two metres.")),
        "{rows:#?}"
    );
}

/// A Modal draws its trigger, which a press reaches on any bead. A press
/// opens the Modal, whose content is drawn boxed under the trigger, and
/// another closes it.
#[test]
fn a_press_on_a_modals_trigger_opens_it_under_the_trigger() {
    let modal = a_press_on("soundings", &[1]);
    assert_eq!(
        drawn_fixture("modal", 48),
        [
            "The survey found silt at the north berth.",
            "",
            "See the soundings",
        ]
    );
    assert_eq!(
        pressable("modal", Takes::NoAnswer),
        [(modal.clone(), "See the soundings".to_string())]
    );
    let open = opened_by(fixture_surface("modal"), &modal);
    assert_eq!(
        rows_of(&open, 48)[2..],
        [
            "See the soundings",
            "┌──────────────────────────────────────────────┐",
            "│ 1.8 m below chart datum at low water.        │",
            "│                                              │",
            "│ Taken on the morning tide.                   │",
            "└──────────────────────────────────────────────┘",
        ]
    );
    let closed = opened_by(open, &modal);
    assert_eq!(rows_of(&closed, 48), drawn_fixture("modal", 48));
}

/// A Button inside an open Modal is pressed where the Modal's content draws
/// it.
#[test]
fn a_button_inside_an_open_modal_is_pressed_where_it_is_drawn() {
    let modal = a_press_on("soundings", &[1]);
    let surface =
        read(&super::fixtures::modal_holding_a_button(), "ark-7dz").expect("the surface is drawn");
    let noted = a_press_on("soundings_when", &[1, 1, 1]);
    let reached = |surface: &Surface| -> Vec<Pressable> {
        surface
            .drawn(48, Takes::Answers)
            .expect("the surface is drawn")
            .pressable
            .into_iter()
            .map(|drawn| drawn.pressable)
            .collect()
    };
    assert_eq!(reached(&surface), std::slice::from_ref(&modal));
    let open = opened_by(surface, &modal);
    assert_eq!(reached(&open), [modal, noted.clone()]);
    assert!(matches!(
        open.press(&noted, "2027-03-04T10:00:00Z", ""),
        Pressed::Answers(_)
    ));
}

/// A press on a Button inside a Modal's trigger opens the Modal as well as
/// doing what the Button does, as a click on the page does. Where no press
/// reaches the Button, the press lands on the Modal.
#[test]
fn a_press_inside_a_modals_trigger_opens_the_modal_too() {
    let surface = |action: Value| {
        read(
            &stored(
                "ark-7d3",
                vec![
                    json!({"id": "root", "component": "Modal", "trigger": "open", "content": "said"}),
                    json!({"id": "open", "component": "Button", "child": "open_said", "action": action}),
                    json!({"id": "open_said", "component": "Text", "text": "Chart"}),
                    json!({"id": "said", "component": "Text", "text": "Soundings"}),
                ],
            ),
            "ark-7d3",
        )
        .expect("it reads")
    };
    let opens_a_link = surface(json!({"functionCall": {"@call": "openUrl",
        "args": {"url": "https://charts.example.org/n.png"}}}));
    let button = a_press_on("open", &[0]);
    let reached: Vec<Pressable> = opens_a_link
        .drawn(40, Takes::NoAnswer)
        .expect("it is drawn")
        .pressable
        .into_iter()
        .map(|drawn| drawn.pressable)
        .collect();
    assert_eq!(reached, std::slice::from_ref(&button));
    let opened = opens_a_link.opened_by(&button, Opened::default());
    assert_eq!(
        rows_of(&opens_a_link.with_opened(opened), 40)[1..],
        [
            "┌──────────────────────────────────────┐",
            "│ Soundings                            │",
            "└──────────────────────────────────────┘",
        ]
    );

    let answers = surface(json!({"event": {"name": "chart"}}));
    let reached: Vec<Pressable> = answers
        .drawn(40, Takes::NoAnswer)
        .expect("it is drawn")
        .pressable
        .into_iter()
        .map(|drawn| drawn.pressable)
        .collect();
    assert_eq!(reached, [a_press_on("root", &[])]);
}

/// Closing the last Modal opened leaves any opened before it open, and
/// there is nothing to close once none is open.
#[test]
fn the_last_modal_opened_closes_first() {
    let surface = read(
        &stored(
            "ark-7d3",
            vec![
                json!({"id": "root", "component": "Modal", "trigger": "outer_said", "content": "inner"}),
                json!({"id": "outer_said", "component": "Text", "text": "Survey"}),
                json!({"id": "inner", "component": "Modal", "trigger": "inner_said", "content": "detail"}),
                json!({"id": "inner_said", "component": "Text", "text": "Soundings"}),
                json!({"id": "detail", "component": "Text", "text": "1.8 m"}),
            ],
        ),
        "ark-7d3",
    )
    .expect("it reads");
    let both = opened_by(
        opened_by(surface, &a_press_on("root", &[])),
        &a_press_on("inner", &[1]),
    );
    assert!(rows_of(&both, 30).iter().any(|row| row.contains("1.8 m")));
    let closed = both.opened().closing_the_last().expect("a Modal is open");
    let outer = both.with_opened(closed);
    let rows = rows_of(&outer, 30);
    assert!(rows.iter().any(|row| row.contains("Soundings")));
    assert!(!rows.iter().any(|row| row.contains("1.8 m")));
    let none = outer
        .opened()
        .closing_the_last()
        .expect("the first Modal is open");
    assert_eq!(none.closing_the_last(), None);
}

/// A list template draws its template once for each item, and a Row whose
/// children fit across the width lays them side by side.
#[test]
fn a_list_template_draws_each_item_and_a_row_that_fits_lies_across() {
    assert_eq!(
        drawn_fixture("list-template", 60),
        [
            "2 tenders came back for the north berth.",
            "",
            "┌──────────────────────────────────────────────────────────┐",
            "│ Gull Rock Dredging  £4,200.00  3 days on site  [ Award ] │",
            "└──────────────────────────────────────────────────────────┘",
            "┌──────────────────────────────────────────────────────────┐",
            "│ Saltmarsh Marine  £3,850.50  One day on site  [ Award ]  │",
            "└──────────────────────────────────────────────────────────┘",
        ]
    );
}

/// A Row whose children do not fit across the width draws them one under
/// another rather than cutting any of them.
#[test]
fn a_row_too_wide_for_the_window_draws_its_children_one_under_another() {
    assert_eq!(
        drawn_fixture("list-template", 40)[2..7],
        [
            "┌──────────────────────────────────────┐",
            "│ Gull Rock Dredging                   │",
            "│ £4,200.00                            │",
            "│ 3 days on site                       │",
            "│ [ Award ]                            │",
        ]
    );
}

/// Every input shows the value the data model holds, and a value nobody has
/// given as a dash: a field after its label, a box ticked or not, and each
/// option of a choice marked as chosen or not.
#[test]
fn every_input_shows_the_value_the_data_model_holds() {
    assert_eq!(
        drawn_fixture("inputs", 60),
        [
            "Notes for the skipper: —",
            "",
            "☐ Tow the barge in",
            "",
            "Which berths?",
            "  ☐ North berth",
            "  ☐ South berth",
            "  ☐ Fuel pontoon",
            "",
            "Which crew?",
            "  ◉ Day crew",
            "  ○ Night crew",
            "",
            "Start: 2027-03-15 06:30",
            "",
            "[ Book it ]",
        ]
    );
}

/// On a bead that takes an answer, a press reaches each input and each
/// option of a ChoicePicker, in the order the surface draws them, and each
/// is drawn in its own colours.
#[test]
fn on_a_bead_taking_an_answer_a_press_reaches_each_input_and_each_option() {
    assert_eq!(
        pressable("inputs", Takes::Answers),
        [
            (
                a_press_on("note", &[0]),
                "Notes for the skipper: —".to_string()
            ),
            (a_press_on("tow", &[1]), "☐ Tow the barge in".to_string()),
            (a_choice_of("berths", &[2], 0), "☐ North berth".to_string()),
            (a_choice_of("berths", &[2], 1), "☐ South berth".to_string()),
            (a_choice_of("berths", &[2], 2), "☐ Fuel pontoon".to_string()),
            (a_choice_of("crew", &[3], 0), "◉ Day crew".to_string()),
            (a_choice_of("crew", &[3], 1), "○ Night crew".to_string()),
            (
                a_press_on("start", &[4]),
                "Start: 2027-03-15 06:30".to_string()
            ),
            (a_press_on("book", &[5]), "[ Book it ]".to_string()),
        ]
    );
}

/// On a bead that takes no answer, no press reaches an input, and each is
/// drawn greyed, labels and all.
#[test]
fn on_a_bead_taking_no_answer_every_input_is_greyed() {
    assert_eq!(pressable("inputs", Takes::NoAnswer), []);
    let fixture = super::fixtures::fixture("inputs");
    let drawn = read(&fixture.stored, fixture.bead())
        .and_then(|surface| surface.drawn(60, Takes::NoAnswer))
        .expect("it is drawn");
    let row = drawn
        .rows
        .iter()
        .find(|row| {
            row.iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
                == "Which crew?"
        })
        .expect("the picker's label is drawn");
    for span in row.iter().chain(&drawn.rows[0]) {
        assert_eq!(span.style, span.style.patch(palette::QUIET), "{span:?}");
    }
}

/// `surface` drawn in 60 columns on a bead that takes an answer, a row of
/// text at a time.
fn answering_rows(surface: &Surface) -> Vec<String> {
    surface
        .drawn(60, Takes::Answers)
        .expect("the surface is drawn")
        .rows
        .iter()
        .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
        .collect()
}

/// The rows of the checks fixture drawn above its Button, which hold its
/// inputs.
fn above_the_button(rows: Vec<String>) -> Vec<String> {
    let button = rows
        .iter()
        .position(|row| row == "[ File the movement ]")
        .expect("the Button is drawn");
    rows[..button].to_vec()
}

/// The checks fixture's Button and the rows drawn under it.
fn from_the_button(rows: Vec<String>) -> Vec<String> {
    let button = rows
        .iter()
        .position(|row| row == "[ File the movement ]")
        .expect("the Button is drawn");
    rows[button..].to_vec()
}

/// A Button that a failing check disables says the first failing check's
/// message under it, for each press the checks fixture names, and says
/// nothing once every check holds.
#[test]
fn a_button_a_failing_check_disables_says_its_first_message_under_it() {
    let fixture = super::fixtures::fixture("checks");
    let presses = fixture.expect["presses"]
        .as_array()
        .expect("it names presses");
    assert!(presses.iter().any(|press| press.get("respond").is_some()));
    for press in presses {
        let mut surface = read(&fixture.stored, fixture.bead()).expect("it is drawn");
        for setting in press["set"].as_array().into_iter().flatten() {
            let component = setting["component"].as_str().expect("names an input");
            surface = set(surface, component, &setting["value"]);
        }
        let mut wanted = vec!["[ File the movement ]".to_string()];
        if let Some(disabled) = press["disabled"].as_array() {
            wanted.push(disabled[0].as_str().expect("a message").to_string());
        }
        assert_eq!(
            from_the_button(answering_rows(&surface)),
            wanted,
            "{}",
            press["set"]
        );
    }
}

/// A Button beside its siblings takes the width of the message under it
/// where the message is the wider, as the page sizes it.
#[test]
fn a_button_in_a_row_is_as_wide_as_its_failing_checks_message() {
    let components = vec![
        json!({"id": "root", "component": "Row", "children": ["ready", "go"]}),
        json!({"id": "ready", "component": "Text", "text": "Ready?"}),
        json!({"id": "go", "component": "Button", "child": "label",
               "@checks": [{"condition": {"@call": "required", "args": {"value": {"@path": "/vessel"}}},
                            "message": "Name the vessel"}],
               "action": {"event": {"name": "go"}}}),
        json!({"id": "label", "component": "Text", "text": "Go"}),
    ];
    let stored = stored_with("ark-7d3", components, json!({"vessel": ""}));
    assert_eq!(
        drawn_rows(&stored, 60),
        Ok(vec![
            "Ready?  [ Go ]".to_string(),
            "        Name the vessel".to_string(),
        ])
    );
}

/// A Button's failing check is said in the colour of a fault where the
/// Button would otherwise answer the bead, and greyed where it would not.
#[test]
fn a_buttons_failing_check_is_said_as_a_fault_unless_the_button_is_greyed_anyway() {
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["file"]}),
        json!({"id": "file", "component": "Button", "child": "label",
               "@checks": [{"condition": {"@call": "required", "args": {"value": {"@path": "/vessel"}}},
                            "message": "Name the vessel"}],
               "action": {"event": {"name": "file"}}}),
        json!({"id": "label", "component": "Text", "text": "File"}),
    ];
    let stored = stored_with("ark-7d3", components, json!({"vessel": ""}));
    let surface = read(&stored, "ark-7d3").expect("it is drawn");
    let message_in = |takes| {
        let last = surface
            .drawn(60, takes)
            .expect("it is drawn")
            .rows
            .into_iter()
            .last()
            .expect("a row is drawn");
        assert_eq!(
            last.iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            "Name the vessel",
            "{takes:?}"
        );
        last
    };
    for span in message_in(Takes::Answers).iter() {
        assert_eq!(
            span.style,
            span.style.patch(palette::FAILING_CHECK),
            "{span:?}"
        );
    }
    for span in message_in(Takes::NoAnswer).iter() {
        assert_eq!(span.style, span.style.patch(palette::QUIET), "{span:?}");
    }
}

/// An input whose check fails says that check's message under it, as the
/// page does, and says nothing once the check holds.
#[test]
fn an_input_whose_check_fails_says_its_message_under_it() {
    let fixture = super::fixtures::fixture("checks");
    let surface = read(&fixture.stored, fixture.bead()).expect("it is drawn");
    assert_eq!(
        above_the_button(answering_rows(&surface)),
        [
            "Vessel: —",
            "Name the vessel",
            "",
            "Permit: MP-0000",
            "",
            "Engine: —",
            "",
            "☐ Towed in",
            "",
            "☐ Arrives after dark",
            "",
        ]
    );

    let named = set(surface, "vessel", &json!("Kittiwake"));
    assert_eq!(
        above_the_button(answering_rows(&named)),
        [
            "Vessel: Kittiwake",
            "",
            "Permit: MP-0000",
            "",
            "Engine: —",
            "",
            "☐ Towed in",
            "",
            "☐ Arrives after dark",
            "",
        ]
    );
}

/// Every kind of input says the message of its check that fails, under the
/// whole input, and a check whose condition and it give no message says
/// nothing.
#[test]
fn every_kind_of_input_says_its_failing_checks_message_and_a_silent_check_says_nothing() {
    let failing = |message: Option<&str>| match message {
        Some(message) => {
            json!([{"condition": {"@call": "required", "args": {"value": {"@path": "/unset"}}},
                                 "message": message}])
        }
        None => json!([{"condition": {"@path": "/ready"}}]),
    };
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["towed", "berth", "arrives", "skipper"]}),
        json!({"id": "towed", "component": "CheckBox", "label": "Towed in", "value": {"@path": "/towed"},
               "@checks": failing(Some("Say whether she is towed"))}),
        json!({"id": "berth", "component": "ChoicePicker", "label": "Berth", "value": {"@path": "/berth"},
               "options": [{"label": "North", "value": "north"}, {"label": "South", "value": "south"}],
               "@checks": failing(Some("Pick a berth"))}),
        json!({"id": "arrives", "component": "DateTimeInput", "label": "Arrives", "value": {"@path": "/arrives"},
               "@checks": failing(Some("Give her arrival"))}),
        json!({"id": "skipper", "component": "TextField", "label": "Skipper", "value": {"@path": "/skipper"},
               "@checks": failing(None)}),
    ];
    let stored = stored_with(
        "ark-7d3",
        components,
        json!({"towed": false, "berth": [], "arrives": "", "skipper": "", "ready": false}),
    );
    assert_eq!(
        drawn_rows(&stored, 60),
        Ok([
            "☐ Towed in",
            "Say whether she is towed",
            "",
            "Berth",
            "  ○ North",
            "  ○ South",
            "Pick a berth",
            "",
            "Arrives: —",
            "Give her arrival",
            "",
            "Skipper: —",
        ]
        .map(str::to_string)
        .to_vec())
    );
}

/// A Slider says the message of its check that fails under its bar, as the
/// page does.
#[test]
fn a_slider_says_its_failing_checks_message_under_its_bar() {
    let components = vec![
        json!({"id": "root", "component": "Slider", "label": "Draught", "value": {"@path": "/draught"},
               "max": 10,
               "@checks": [{"condition": {"@call": "numeric", "args": {"value": {"@path": "/draught"}, "min": 2}},
                            "message": "She draws at least two metres"}]}),
    ];
    let rows = drawn_rows(
        &stored_with("ark-7d3", components, json!({"draught": 1})),
        60,
    )
    .expect("it is drawn");
    assert_eq!(
        rows.last().map(String::as_str),
        Some("She draws at least two metres"),
        "{rows:?}"
    );
}

/// A Row sizes a Button or an input by its failing check's message as well
/// as the rest of it, and reads each of its checks once for sizing and
/// drawing it both, so a check that costs over half of what the drawing may
/// spend still draws.
#[test]
fn a_button_or_input_in_a_row_reads_its_checks_once() {
    let check = json!([{"condition": {"@call": "regex", "args": {"value": {"@path": "/log"}, "pattern": "^Moored"}},
                        "message": "Log the mooring"}]);
    let checked = [
        json!({"id": "moor", "component": "Button", "child": "label",
               "action": {"event": {"name": "moor"}}, "@checks": check}),
        json!({"id": "moor", "component": "TextField", "label": "Log", "value": {"@path": "/log"},
               "@checks": check}),
    ];
    for checked in checked {
        let components = vec![
            json!({"id": "root", "component": "Row", "children": ["moor"]}),
            checked.clone(),
            json!({"id": "label", "component": "Text", "text": "Moor her"}),
        ];
        let model = json!({"log": "a".repeat(2_000)});
        let rows = drawn_rows(&stored_with("ark-7d3", components, model), 60)
            .unwrap_or_else(|refusal| panic!("{checked} is not drawn: {refusal:?}"));
        assert_eq!(
            rows.last().map(String::as_str),
            Some("Log the mooring"),
            "{checked}: {rows:?}"
        );
    }
}

/// An input whose check costs more than the drawing may spend is drawn
/// saying nothing for it, and so is the rest of the surface, since the
/// reader may still fill the input in.
#[test]
fn an_input_whose_check_costs_too_much_is_drawn_without_its_message() {
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["log", "after"]}),
        json!({"id": "log", "component": "TextField", "label": "Log", "value": {"@path": "/log"},
               "@checks": [{"condition": {"@call": "regex",
                                          "args": {"value": {"@path": "/log"}, "pattern": "^Moored"}},
                            "message": "Log the mooring"}]}),
        json!({"id": "after", "component": "Text", "text": "Moor her"}),
    ];
    let model = json!({"log": "a".repeat(4_000)});
    let rows = drawn_rows(&stored_with("ark-7d3", components, model), 60)
        .unwrap_or_else(|refusal| panic!("the surface is not drawn: {refusal:?}"));
    assert!(
        !rows.iter().any(|row| row.contains("Log the mooring")),
        "{rows:?}"
    );
    assert_eq!(
        rows.last().map(String::as_str),
        Some("Moor her"),
        "{rows:?}"
    );
}

/// A Button a press cannot answer from is drawn greyed without the message
/// of a check that costs more than the drawing may spend, and so is the rest
/// of the surface, since its checks decide no press.
#[test]
fn a_button_that_cannot_answer_is_drawn_without_a_check_that_costs_too_much() {
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["moor", "after"]}),
        json!({"id": "moor", "component": "Button", "child": "label",
               "action": {"event": {"name": "moor"}},
               "@checks": [{"condition": {"@call": "regex",
                                          "args": {"value": {"@path": "/log"}, "pattern": "^Moored"}},
                            "message": "Log the mooring"}]}),
        json!({"id": "label", "component": "Text", "text": "Moor her"}),
        json!({"id": "after", "component": "Text", "text": "Cast off"}),
    ];
    let model = json!({"log": "a".repeat(4_000)});
    let rows = drawn_rows(&stored_with("ark-7d3", components, model), 60)
        .unwrap_or_else(|refusal| panic!("the surface is not drawn: {refusal:?}"));
    assert!(
        !rows.iter().any(|row| row.contains("Log the mooring")),
        "{rows:?}"
    );
    assert_eq!(
        rows.last().map(String::as_str),
        Some("Cast off"),
        "{rows:?}"
    );
}

/// An input's checks are read on an allowance of their own, so a check that
/// costs most of what the drawing may spend still leaves the drawing all of
/// it for the rest of the surface.
#[test]
fn an_input_check_leaves_the_drawing_its_budget() {
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["log", "after"]}),
        json!({"id": "log", "component": "TextField", "label": "Log", "value": {"@path": "/log"},
               "@checks": [{"condition": {"@call": "regex",
                                          "args": {"value": {"@path": "/log"}, "pattern": "^Moored"}},
                            "message": "Log the mooring"}]}),
        json!({"id": "after", "component": "Text", "text": {"@path": "/after"}}),
    ];
    let model =
        json!({"log": "a".repeat(3_500), "after": format!("{}Moor her", "ab ".repeat(400_000))});
    let rows = drawn_rows(&stored_with("ark-7d3", components, model), 60)
        .unwrap_or_else(|refusal| panic!("the surface is not drawn: {refusal:?}"));
    assert!(rows.iter().any(|row| row == "Log the mooring"));
    assert!(rows.last().is_some_and(|row| row.ends_with("Moor her")));
}

/// A failing check's message that would cost more than the drawing may
/// spend to lay out says nothing, and the rest of the surface is drawn.
#[test]
fn a_check_message_too_long_to_lay_out_says_nothing() {
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["log", "after"]}),
        json!({"id": "log", "component": "TextField", "label": "Log", "value": {"@path": "/unset"},
               "@checks": [{"condition": {"@path": "/permit"}}]}),
        json!({"id": "after", "component": "Text", "text": "Moor her"}),
    ];
    let model = json!({"unset": "", "permit": {"valid": false, "message": "\n".repeat(2_000_000)}});
    let rows = drawn_rows(&stored_with("ark-7d3", components, model), 60)
        .unwrap_or_else(|refusal| panic!("the surface is not drawn: {refusal:?}"));
    assert_eq!(
        rows.last().map(String::as_str),
        Some("Moor her"),
        "{rows:?}"
    );
}

/// A failing check says what the page says for it. A check that reads a
/// result from the data model says that result's message before its own,
/// because the result carries the finding. A check that calls a function
/// says its own message before the function's.
#[test]
fn a_failing_check_says_the_message_the_page_does() {
    let field = |id: &str, check: Value| {
        json!({"id": id, "component": "TextField", "label": id, "value": {"@path": "/unset"},
               "@checks": [check]})
    };
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["called", "named", "found", "unfound", "listed"]}),
        field(
            "called",
            json!({"condition": {"@call": "required", "args": {"value": {"@path": "/unset"}}}}),
        ),
        field(
            "named",
            json!({"condition": {"@call": "required", "args": {"value": {"@path": "/unset"}}},
                   "message": "Name the vessel"}),
        ),
        field(
            "found",
            json!({"condition": {"@path": "/permit"}, "message": "Check the permit"}),
        ),
        field(
            "unfound",
            json!({"condition": {"@path": "/survey"}, "message": "Book a survey"}),
        ),
        field("listed", json!({"condition": {"@path": "/crew"}})),
    ];
    let stored = stored_with(
        "ark-7d3",
        components,
        json!({"unset": "", "permit": {"valid": false, "message": "Permit expired"},
               "survey": {"valid": false},
               "crew": {"valid": false, "message": ["Name the skipper", null, 2.5]}}),
    );
    assert_eq!(
        drawn_rows(&stored, 60),
        Ok([
            "called: —",
            "This field is required.",
            "",
            "named: —",
            "Name the vessel",
            "",
            "found: —",
            "Permit expired",
            "",
            "unfound: —",
            "Book a survey",
            "",
            "listed: —",
            "Name the skipper,,2.5",
        ]
        .map(str::to_string)
        .to_vec())
    );
}

/// A check holds where the page reads what its condition gives as true, as
/// JavaScript does: any text but the empty, any list, and a result whose
/// `valid` is any such value.
#[test]
fn a_check_holds_where_the_page_reads_its_condition_as_true() {
    for (given, holds) in [
        (json!("no"), true),
        (json!([]), true),
        (json!({"valid": 1}), true),
        (json!({"valid": "false"}), true),
        (json!(""), false),
        (json!(0), false),
        (json!(null), false),
        (json!({"valid": 0}), false),
    ] {
        let components = vec![
            json!({"id": "root", "component": "Button", "child": "go_label",
                   "action": {"event": {"name": "moor"}},
                   "@checks": [{"condition": {"@path": "/given"}, "message": "Not yet"}]}),
            json!({"id": "go_label", "component": "Text", "text": "Moor her"}),
        ];
        let stored = stored_with("ark-7d3", components, json!({"given": given}));
        let surface = read(&stored, "ark-7d3").expect("it is drawn");
        assert_eq!(
            matches!(
                surface.press(&a_press_on("root", &[]), "2026-03-02T09:00:00.000Z", ""),
                Pressed::Answers(_)
            ),
            holds,
            "{given}"
        );
    }
}

/// A check whose result is only a warning or a note neither disables its
/// Button nor says anything, as on the page: the press sends.
#[test]
fn a_check_result_of_warning_or_info_severity_lets_the_press_through() {
    for severity in ["warning", "info"] {
        let components = vec![
            json!({"id": "root", "component": "Button", "child": "go_label",
                   "action": {"event": {"name": "moor"}},
                   "@checks": [{"condition": {"@path": "/tide"}, "message": "Mind the tide"}]}),
            json!({"id": "go_label", "component": "Text", "text": "Moor her"}),
        ];
        let stored = stored_with(
            "ark-7d3",
            components,
            json!({"tide": {"valid": false, "severity": severity, "message": "The tide is low"}}),
        );
        let surface = read(&stored, "ark-7d3").expect("it is drawn");
        assert_eq!(answering_rows(&surface), ["[ Moor her ]"], "{severity}");
        assert!(
            matches!(
                surface.press(&a_press_on("root", &[]), "2026-03-02T09:00:00.000Z", ""),
                Pressed::Answers(_)
            ),
            "{severity}"
        );
    }
}

/// A failing check's message is drawn in the colour of a fault where a
/// press reaches its input, and greyed with the input where none does.
#[test]
fn a_failing_checks_message_is_drawn_as_a_fault_unless_its_input_is_greyed() {
    let fixture = super::fixtures::fixture("checks");
    let surface = read(&fixture.stored, fixture.bead()).expect("it is drawn");
    let message_in = |takes| {
        surface
            .drawn(60, takes)
            .expect("it is drawn")
            .rows
            .into_iter()
            .find(|row| {
                row.iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
                    == "Name the vessel"
            })
            .expect("the message is drawn")
    };
    for span in message_in(Takes::Answers).iter() {
        assert_eq!(
            span.style,
            span.style.patch(palette::FAILING_CHECK),
            "{span:?}"
        );
    }
    for span in message_in(Takes::NoAnswer).iter() {
        assert_eq!(span.style, span.style.patch(palette::QUIET), "{span:?}");
    }
}

/// An empty TextField shows its placeholder after its label, in the grey of
/// a hint, and a TextField holding a value shows the value instead.
#[test]
fn an_empty_field_shows_its_placeholder_in_grey() {
    let field = |value: &str| {
        let components = vec![
            json!({"id": "root", "component": "TextField", "label": "Skipper", "placeholder": "Who takes her out", "value": {"@path": "/skipper"}}),
        ];
        let stored = stored_with("ark-7d3", components, json!({"skipper": value}));
        read(&stored, "ark-7d3")
            .and_then(|surface| surface.drawn(60, Takes::Answers))
            .expect("it is drawn")
            .rows
    };

    let empty = field("");
    let said: Vec<(String, bool)> = empty[0]
        .iter()
        .map(|span| {
            let quiet = span.style == span.style.patch(palette::QUIET);
            (span.content.to_string(), quiet)
        })
        .collect();
    assert_eq!(
        said,
        [
            ("Skipper: ".to_string(), false),
            ("Who takes her out".to_string(), true)
        ]
    );

    let given: String = field("Morwenna")[0]
        .iter()
        .map(|span| span.content.as_ref())
        .collect();
    assert_eq!(given, "Skipper: Morwenna");
}

/// A placeholder too long to sit beside its label wraps under it.
#[test]
fn a_placeholder_too_long_for_its_row_wraps_under_the_label() {
    let components = vec![
        json!({"id": "root", "component": "TextField", "label": "Skipper", "placeholder": "Whoever takes her out", "value": {"@path": "/skipper"}}),
    ];
    let stored = stored_with("ark-7d3", components, json!({"skipper": ""}));
    assert_eq!(
        drawn_rows(&stored, 20),
        Ok(vec![
            "Skipper:".to_string(),
            "Whoever takes her".to_string(),
            "out".to_string()
        ])
    );
}

/// A DateTimeInput shows what the page's fields show: the date, the time to
/// the minute, or both, as the input takes them.
#[test]
fn a_date_time_input_shows_what_the_pages_fields_hold() {
    let moment = |enabled: Value, value: &str| {
        let mut input = json!({"id": "root", "component": "DateTimeInput", "label": "Start", "value": {"@path": "/start"}});
        for (key, on) in enabled.as_object().expect("flags") {
            input[key] = on.clone();
        }
        let stored = stored_with("ark-7d3", vec![input], json!({"start": value}));
        drawn_rows(&stored, 60).expect("it is drawn")
    };
    let both = json!({"enableDate": true, "enableTime": true});
    let at_dawn = "2027-03-15T06:30:15";

    assert_eq!(moment(both.clone(), at_dawn), ["Start: 2027-03-15 06:30"]);
    assert_eq!(moment(json!({}), at_dawn), ["Start: 2027-03-15"]);
    assert_eq!(
        moment(json!({"enableTime": true}), at_dawn),
        ["Start: 06:30"]
    );
    assert_eq!(moment(both.clone(), "06:30:15"), ["Start: 06:30"]);
    assert_eq!(moment(both, ""), ["Start: —"]);
}

/// A TextField holding a line break is drawn greyed and reached by no
/// press, because the window's entry is one line and would lose the break.
#[test]
fn a_field_holding_a_line_break_takes_no_edit() {
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["address", "town"]}),
        json!({"id": "address", "component": "TextField", "label": "Address", "variant": "longText", "value": {"@path": "/address"}}),
        json!({"id": "town", "component": "TextField", "label": "Town", "value": {"@path": "/town"}}),
    ];
    let stored = stored_with(
        "ark-7d3",
        components,
        json!({"address": "4 Quay Road\nSaltmarsh", "town": "Saltmarsh"}),
    );
    let drawn = read(&stored, "ark-7d3")
        .and_then(|surface| surface.drawn(60, Takes::Answers))
        .expect("it is drawn");

    let reached: Vec<&Pressable> = drawn
        .pressable
        .iter()
        .map(|drawn| &drawn.pressable)
        .collect();
    assert_eq!(reached, [&a_press_on("town", &[1])]);
}

/// An input bound to no path has nowhere in the data model to write, so no
/// press reaches it.
#[test]
fn an_input_bound_to_no_path_takes_no_edit() {
    let components = vec![
        json!({"id": "root", "component": "CheckBox", "label": "Tow the barge in", "value": true}),
    ];
    let surface = read(&stored("ark-7d3", components), "ark-7d3").expect("it is read");
    let drawn = surface.drawn(60, Takes::Answers).expect("it is drawn");

    assert!(drawn.pressable.is_empty(), "{:?}", drawn.pressable);
    assert_eq!(
        surface.operated(&a_press_on("root", &[]), "2027-03-02T15:00:00Z", ""),
        Operated::Nothing
    );
}

/// A field's value keeps the lines it was written in, blank ones and all.
#[test]
fn a_field_keeps_the_lines_its_value_was_written_in() {
    let field = json!({"id": "root", "component": "TextField", "label": "Address", "variant": "longText", "value": {"@path": "/address"}});
    let stored = stored_with(
        "ark-7d3",
        vec![field],
        json!({"address": "4 Quay Road\n\nSaltmarsh"}),
    );
    assert_eq!(
        drawn_rows(&stored, 40),
        Ok(vec![
            "Address: 4 Quay Road".to_string(),
            String::new(),
            "Saltmarsh".to_string()
        ])
    );
}

/// A vertical divider stands between children side by side, as tall as
/// the tallest of them. Laid one under another, as in a Column or a Row
/// too wide for the window, it has nothing beside it to stand between and
/// draws nothing.
#[test]
fn a_vertical_divider_stands_between_children_side_by_side() {
    let components = |row: &str| {
        vec![
            json!({"id": "root", "component": row, "children": ["tides", "line", "slack"]}),
            json!({"id": "tides", "component": "Column", "children": ["ebb", "flood"]}),
            json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
            json!({"id": "flood", "component": "Text", "text": "Flood"}),
            json!({"id": "line", "component": "Divider", "axis": "vertical"}),
            json!({"id": "slack", "component": "Text", "text": "Slack"}),
        ]
    };
    // A Column takes the whole width the Row gives it, as on the page, and
    // gives up what the others need.
    assert_eq!(
        drawn_rows(&stored("ark-7d3", components("Row")), 40),
        Ok(vec![
            format!("{:30}  │  Slack", "Ebb"),
            format!("{:30}  │  ", ""),
            format!("{:30}  │  ", "Flood"),
        ])
    );
    let under = ["Ebb", "", "Flood", "Slack"].map(String::from).to_vec();
    assert_eq!(
        drawn_rows(&stored("ark-7d3", components("Row")), 12),
        Ok(under.clone())
    );
    assert_eq!(
        drawn_rows(&stored("ark-7d3", components("Column")), 40),
        Ok(["Ebb", "", "Flood", "", "Slack"].map(String::from).to_vec())
    );
}

/// Two Cards in a Row lie side by side, each as wide as what it holds, with
/// the vertical Divider between them, as the page draws them.
#[test]
fn cards_in_a_row_lie_side_by_side() {
    assert_eq!(
        drawn_fixture("row-cards", 60),
        [
            "┌─────────────────┐  │  ┌────────────────┐",
            "│ North berth     │  │  │ South berth    │",
            "│                 │  │  │                │",
            "│ Silted to 1.8 m │  │  │ Clear to 3.2 m │",
            "└─────────────────┘  │  └────────────────┘",
        ]
    );
}

/// Cards that cannot each have the least room a child beside others takes
/// are drawn one under another, the whole width, with no Divider between.
#[test]
fn cards_in_a_row_too_narrow_for_them_lie_one_under_another() {
    let drawn = drawn_fixture("row-cards", 24);
    assert_eq!(drawn.len(), 10);
    assert_eq!(drawn[0], format!("┌{}┐", "─".repeat(22)));
    assert_eq!(drawn[6], format!("│ {:20} │", "South berth"));
}

/// Children weighted 1 and 3 share a Row's width a quarter and three
/// quarters, each wrapping inside its own share.
#[test]
fn weighted_children_share_a_row_by_their_weights() {
    let drawn = drawn_fixture("row-weights", 62);
    let (left, right): (Vec<&str>, Vec<&str>) = drawn
        .iter()
        .map(|row| {
            let at = row.char_indices().nth(17).map_or(row.len(), |(at, _)| at);
            (row[..at].trim_end(), &row[at.min(row.len())..])
        })
        .unzip();
    assert_eq!(
        left.into_iter()
            .filter(|said| !said.is_empty())
            .collect::<Vec<_>>(),
        [
            "High water at",
            "06:12 and",
            "18:40, low",
            "water at 00:05",
            "and 12:27.",
        ]
    );
    assert!(right.iter().all(|said| said.chars().count() <= 45));
    assert!(right[0].starts_with("A westerly wind backs south-westerly through"));
}

/// A Row justified spaceBetween draws its children at its two ends, and one
/// justified end draws them at its right.
#[test]
fn a_justified_row_lays_its_spare_room_where_the_page_does() {
    assert_eq!(
        drawn_fixture("row-justify", 40),
        [
            format!("Ebb{}Flood", " ".repeat(32)),
            String::new(),
            format!("{}Slack  water", " ".repeat(28)),
        ]
    );
}

/// A Column aligned center draws each child at its own width, in the
/// middle of the Column.
#[test]
fn a_column_aligned_center_draws_its_children_in_the_middle() {
    let note = "Moorings are due on the first of the month.";
    assert_eq!(
        drawn_fixture("column-align", 60),
        [
            format!("{}Harbour office", " ".repeat(23)),
            String::new(),
            format!("{}Open from dawn to dusk", " ".repeat(19)),
            String::new(),
            format!("      ┌{}┐", "─".repeat(45)),
            format!("      │ {note} │"),
            format!("      └{}┘", "─".repeat(45)),
        ]
    );
}

/// The paragraphs a Text beside other children draws, five rows of them.
const FIVE_ROWS: &str = "one\n\ntwo\n\nthree";

/// A Column stretched down by a taller child beside it in a Row spreads
/// its children down as it justifies them.
#[test]
fn a_column_stretched_by_a_taller_sibling_spreads_its_children() {
    let components = vec![
        json!({"id": "root", "component": "Row", "children": ["tides", "count"]}),
        json!({"id": "tides", "component": "Column", "justify": "spaceBetween", "children": ["ebb", "flood"]}),
        json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
        json!({"id": "flood", "component": "Text", "text": "Flood"}),
        json!({"id": "count", "component": "Text", "weight": 1, "text": FIVE_ROWS}),
    ];
    let drawn = drawn_rows(&stored("ark-7d3", components), 40).expect("it draws");
    let left: Vec<&str> = drawn
        .iter()
        .map(|row| row.split("  ").next().unwrap_or_default())
        .collect();
    assert_eq!(left, ["Ebb", "", "", "", "Flood"]);
}

/// A Row aligned center or end places a shorter child down beside a taller
/// one, in the middle or at the bottom.
#[test]
fn a_row_aligned_center_or_end_places_a_shorter_child_down() {
    let row = |align: &str| {
        let components = vec![
            json!({"id": "root", "component": "Row", "align": align, "children": ["ebb", "count"]}),
            json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
            json!({"id": "count", "component": "Text", "text": FIVE_ROWS}),
        ];
        drawn_rows(&stored("ark-7d3", components), 40)
            .expect("it draws")
            .iter()
            .map(|row| row.trim_end().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        row("center"),
        ["     one", "", "Ebb  two", "", "     three"]
    );
    assert_eq!(row("end"), ["     one", "", "     two", "", "Ebb  three"]);
    assert_eq!(row("start"), ["Ebb  one", "", "     two", "", "     three"]);
}

/// A Text is as wide as it is written, not as wide as it wraps to, so two
/// Texts that each take more columns than a Row leaves them stack.
#[test]
fn texts_that_would_wrap_beside_each_other_lie_one_under_another() {
    let components = vec![
        json!({"id": "root", "component": "Row", "children": ["west", "east"]}),
        json!({"id": "west", "component": "Text", "text": "Breakwater lighthouse"}),
        json!({"id": "east", "component": "Text", "text": "Harbourage boathouses"}),
    ];
    let drawn = drawn_rows(&stored("ark-7d3", components), 22).expect("it draws");
    assert_eq!(drawn, ["Breakwater lighthouse", "Harbourage boathouses"]);
}

/// A Row whose gaps alone fill the window draws its children one under
/// another without measuring them first, so it draws whatever the same
/// children draw in a Column. A Column leaves a blank row between them and
/// the Row does not.
#[test]
fn a_row_whose_gaps_fill_the_window_draws_whatever_a_column_of_its_children_draws() {
    const CHILDREN: usize = 21;
    let surface = |stacking: &str| {
        vec![
            json!({"id": "root", "component": stacking, "children": vec!["tide"; CHILDREN]}),
            json!({"id": "tide", "component": "Text", "text": "ebb ".repeat(40_000)}),
        ]
    };
    let column = drawn_rows(&stored("ark-7d3", surface("Column")), 40).expect("it draws");
    let row = drawn_rows(&stored("ark-7d3", surface("Row")), 40).expect("it draws");
    let written = |rows: &[String]| -> Vec<String> {
        rows.iter().filter(|row| !row.is_empty()).cloned().collect()
    };
    assert!(written(&row) == written(&column));
}

/// A Card in a Row keeps its box however little it holds.
#[test]
fn a_card_holding_only_a_rule_across_keeps_its_box_in_a_row() {
    let components = vec![
        json!({"id": "root", "component": "Row", "children": ["ruled", "ebb"]}),
        json!({"id": "ruled", "component": "Card", "child": "rule"}),
        json!({"id": "rule", "component": "Divider"}),
        json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
    ];
    let drawn = drawn_rows(&stored("ark-7d3", components), 40).expect("it draws");
    assert!(drawn[0].starts_with('┌'), "{drawn:#?}");
}

/// A child that draws wider than the columns its Row gives it sends the
/// Row's children one under another, so nothing is drawn past the width.
#[test]
fn a_child_drawn_wider_than_its_share_stacks_the_row() {
    let components = vec![
        json!({"id": "root", "component": "Row", "children": ["quoted", "dock"]}),
        json!({"id": "quoted", "component": "Text", "text": "> > > > > > > > a"}),
        json!({"id": "dock", "component": "Text", "text": "Dock"}),
    ];
    let drawn = drawn_rows(&stored("ark-7d3", components), 20).expect("it draws");
    assert!(
        drawn.iter().all(|row| row.chars().count() <= 20),
        "{drawn:#?}"
    );
    assert!(drawn.iter().any(|row| row.trim() == "Dock"), "{drawn:#?}");
}

/// A child that draws nothing takes no more than a column of a Row, so
/// the children that do draw still fit beside one another.
#[test]
fn a_child_that_draws_nothing_leaves_its_row_the_room() {
    let components = vec![
        json!({"id": "root", "component": "Row", "children": ["moorings", "ebb", "flood"]}),
        json!({"id": "moorings", "component": "Column",
            "children": {"componentId": "ebb", "path": "/none"}}),
        json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
        json!({"id": "flood", "component": "Text", "text": "Flood"}),
    ];
    let drawn = drawn_rows(&stored("ark-7d3", components), 20).expect("it draws");
    let drawn: Vec<&str> = drawn.iter().map(|row| row.trim_end()).collect();
    assert_eq!(drawn, ["Ebb  Flood"]);
}

/// Children that draw nothing take no room in a Row, not even the columns
/// between children.
#[test]
fn children_that_draw_nothing_take_no_gap_in_a_row() {
    let components = vec![
        json!({"id": "root", "component": "Row",
            "children": ["moorings", "ebb", "berths", "flood"]}),
        json!({"id": "moorings", "component": "Column",
            "children": {"componentId": "ebb", "path": "/none"}}),
        json!({"id": "berths", "component": "Column",
            "children": {"componentId": "ebb", "path": "/none"}}),
        json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
        json!({"id": "flood", "component": "Text", "text": "Flood"}),
    ];
    let drawn = drawn_rows(&stored("ark-7d3", components), 12).expect("it draws");
    let drawn: Vec<&str> = drawn.iter().map(|row| row.trim_end()).collect();
    assert_eq!(drawn, ["Ebb  Flood"]);
}

/// A Row inside a Row is measured with a column for each child, so one
/// holding a rule across still lies across where there is room.
#[test]
fn a_row_holding_a_rule_across_lies_across_inside_a_row() {
    let components = vec![
        json!({"id": "root", "component": "Row", "children": ["ruled", "flood"]}),
        json!({"id": "ruled", "component": "Row", "children": ["rule", "ebb"]}),
        json!({"id": "rule", "component": "Divider"}),
        json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
        json!({"id": "flood", "component": "Text", "text": "Flood"}),
    ];
    let drawn = drawn_rows(&stored("ark-7d3", components), 40).expect("it draws");
    let drawn: Vec<&str> = drawn.iter().map(|row| row.trim_end()).collect();
    assert_eq!(drawn, ["─  Ebb  Flood"]);
}

/// A child stretched to a height it draws short of, as a centred Column
/// does, is not drawn again at that height, however deep it nests.
#[test]
fn a_child_drawn_short_of_its_stretch_is_not_drawn_again() {
    const DEEP: usize = 30;
    let mut components = vec![
        json!({"id": "root", "component": "Row", "children": ["tall", "row_1"]}),
        json!({"id": "tall", "component": "Text", "text": FIVE_ROWS}),
        json!({"id": format!("row_{DEEP}"), "component": "Column", "justify": "center",
            "children": ["ebb"]}),
        json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
    ];
    for at in 1..DEEP {
        components.push(json!({"id": format!("row_{at}"), "component": "Row",
            "children": [format!("row_{}", at + 1)]}));
    }
    let drawn = drawn_rows(&stored("ark-7d3", components), 40).expect("it draws");
    assert_eq!(drawn[2].trim_end(), "two    Ebb");
}

/// Rows stretched inside Rows each draw what they hold once, however deep
/// they nest.
#[test]
fn rows_stretched_inside_rows_draw_their_children_once() {
    const DEEP: usize = 24;
    let mut components = vec![
        json!({"id": format!("row_{DEEP}"), "component": "Column", "justify": "spaceBetween",
            "children": ["ebb", "flood"]}),
        json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
        json!({"id": "flood", "component": "Text", "text": "Flood"}),
    ];
    for at in 0..DEEP {
        let name = if at == 0 {
            "root".to_string()
        } else {
            format!("row_{at}")
        };
        components.push(json!({"id": name, "component": "Row",
            "children": [format!("tide_{at}"), format!("row_{}", at + 1)]}));
        components.push(json!({"id": format!("tide_{at}"), "component": "Text",
            "text": vec!["x"; DEEP + 2 - at].join("\n\n")}));
    }
    let drawn = drawn_rows(&stored("ark-7d3", components), 200).expect("it draws");
    assert!(
        drawn
            .last()
            .is_some_and(|row| row.trim_end().ends_with("Flood")),
        "{drawn:#?}"
    );
}

/// Asking whether a Row beside a taller child draws differently stretched
/// is paid for, so a surface that names the same Row many times over, deep
/// down, is too large to draw rather than asked about without end.
#[test]
fn asking_whether_a_row_stretches_is_paid_for() {
    const PAIRS: usize = 28;
    let mut components = vec![
        json!({"id": "root", "component": "Row", "children": ["tall", "short"]}),
        json!({"id": "tall", "component": "Text", "text": FIVE_ROWS}),
        json!({"id": "short", "component": "Row", "children": ["ebb", "named_0"]}),
        json!({"id": "ebb", "component": "Text", "text": "Ebb"}),
    ];
    for at in 0..PAIRS {
        let next = if at + 1 < PAIRS {
            format!("named_{}", at + 1)
        } else {
            "ebb".to_string()
        };
        components.push(json!({"id": format!("named_{at}"), "component": "Row",
            "children": [format!("each_{at}"), format!("each_{at}")]}));
        components.push(json!({"id": format!("each_{at}"), "component": "Row",
            "children": {"componentId": next, "path": "/none"}}));
    }
    assert_eq!(
        drawn_rows(&stored("ark-7d3", components), 40).err(),
        Some(Refusal::TooLarge)
    );
}

/// Every `${` a template does not escape opens an expression, as A2UI reads
/// a template, so one that does not read is malformed, whether the surface
/// writes the template or its data model holds it.
#[test]
fn a_template_holding_an_expression_that_does_not_read_is_malformed() {
    let text = |template: Value| {
        vec![
            json!({"id": "root", "component": "Text", "text": {"@call": "formatString", "args": {"value": template}}}),
        ]
    };
    for template in ["${formatNumber(value: )}", "Due ${/cutoff", "${/cut off}"] {
        assert_eq!(
            read(&stored("ark-7d3", text(json!(template))), "ark-7d3").err(),
            Some(Refusal::Malformed),
            "{template}"
        );
        let held = stored_with(
            "ark-7d3",
            text(json!({"@path": "/note"})),
            json!({"note": template}),
        );
        assert_eq!(drawn_rows(&held, 40), Err(Refusal::Malformed), "{template}");
    }
    let deep = format!("{}${{/x}}{}", "${not(value:".repeat(20), ")}".repeat(20));
    assert_eq!(
        read(&stored("ark-7d3", text(json!(deep))), "ark-7d3").err(),
        Some(Refusal::TooLarge)
    );
}

/// A template's expression can be a literal, whether the surface writes the
/// template or its data model holds it.
#[test]
fn a_template_draws_a_literal_it_holds() {
    let text = |template: Value| {
        vec![
            json!({"id": "root", "component": "Text", "text": {"@call": "formatString", "args": {"value": template}}}),
        ]
    };
    let template = "Status: ${'ready'}, ${42} berths${''}";
    let shown = Ok(vec!["Status: ready, 42 berths".to_string()]);
    assert_eq!(
        drawn_rows(&stored("ark-7d3", text(json!(template))), 40),
        shown
    );
    let held = stored_with(
        "ark-7d3",
        text(json!({"@path": "/note"})),
        json!({"note": template}),
    );
    assert_eq!(drawn_rows(&held, 40), shown);
}

/// An image's description wider than the window is drawn whole, hanging
/// under itself, and the URL the terminal opens the image at follows it on
/// a row of its own.
#[test]
fn an_image_whose_description_is_wider_than_the_window_shows_every_word() {
    let description = "Depth chart of the north berth at low water springs";
    let components = vec![json!({
        "id": "root",
        "component": "Image",
        "url": "https://charts.example.org/n.png",
        "description": description,
    })];
    let drawn = read(&stored("ark-7d3", components), "ark-7d3")
        .and_then(|surface| surface.drawn(40, Takes::NoAnswer))
        .expect("it is drawn");
    let rows: Vec<String> = drawn
        .rows
        .iter()
        .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
        .collect();

    assert_eq!(
        rows,
        [
            "▣ Depth chart of the north berth at low",
            "  water springs",
            "  https://charts.example.org/n.png",
        ]
    );
    let said: Vec<&str> = rows.iter().flat_map(|row| row.split_whitespace()).collect();
    for word in description.split_whitespace() {
        assert!(said.contains(&word), "{word}");
    }
    assert_eq!(
        drawn.links,
        [(2, 1, "https://charts.example.org/n.png".to_string())]
    );
}

/// Where the terminal holds an Image's picture, the Image draws it above
/// its description, in cells whose colours are the picture's id and its
/// placement's, and places it from every row. Where the terminal holds
/// none, the Image draws its link, and asks for the picture.
#[test]
fn an_image_draws_its_picture_where_the_terminal_holds_it_and_its_link_where_not() {
    const CHART: &str = "https://charts.example.org/n.png";
    let components = vec![json!({
        "id": "root",
        "component": "Image",
        "url": CHART,
        "description": "Depth chart of the north berth",
    })];
    let surface = read(&stored("ark-7d3", components), "ark-7d3").expect("it reads");
    let text = |rows: &[Vec<ratatui::text::Span>]| -> Vec<String> {
        rows.iter()
            .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
            .collect()
    };

    let unheld = surface
        .drawn_with(40, Pictures::NONE, Takes::NoAnswer)
        .expect("it is drawn");
    assert_eq!(
        text(&unheld.rows),
        [
            "▣ Depth chart of the north berth",
            "  https://charts.example.org/n.png"
        ]
    );
    assert_eq!(unheld.links, [(1, 1, CHART.to_string())]);
    assert!(unheld.placed.is_empty());
    assert_eq!(unheld.wanted, [CHART]);

    let chart = Picture {
        id: 0xBD_0001,
        width: 160,
        height: 80,
    };
    let pictures = Pictures {
        held: [(CHART.to_string(), chart)].into(),
        cell: Cell::UNSAID,
    };
    let held = surface
        .drawn_with(40, &pictures, Takes::NoAnswer)
        .expect("it is drawn");
    let (columns, rows) = picture::sized(chart, 40, Cell::UNSAID);
    assert_eq!((columns, rows), (20, 5));
    let cells = picture::placeholders(columns, rows);
    assert_eq!(text(&held.rows[..rows]), cells);
    assert!(held.rows[..rows]
        .iter()
        .flatten()
        .all(|span| span.style == palette::picture(chart.id, picture::placement(columns, rows))));
    assert_eq!(
        held.placed,
        (0..rows)
            .map(|row| (row, 0, picture::placed(chart.id, columns, rows)))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        text(&held.rows[rows..]),
        [
            "▣ Depth chart of the north berth",
            "  https://charts.example.org/n.png"
        ]
    );
    assert!(held.wanted.is_empty());
}

/// An Image laid beside its siblings places its picture from every row it
/// draws, at the span its cells start.
#[test]
fn an_image_beside_its_siblings_places_its_picture() {
    const CHART: &str = "https://charts.example.org/n.png";
    let components = vec![
        json!({"id": "root", "component": "Row", "children": ["berth", "chart"]}),
        json!({"id": "berth", "component": "Text", "text": "North"}),
        json!({
            "id": "chart",
            "component": "Image",
            "url": CHART,
            "description": "Depth chart",
        }),
    ];
    let surface = read(&stored("ark-7d3", components), "ark-7d3").expect("it reads");
    let chart = Picture {
        id: 0xBD_0001,
        width: 40,
        height: 40,
    };
    let pictures = Pictures {
        held: [(CHART.to_string(), chart)].into(),
        cell: Cell::UNSAID,
    };
    let drawn = surface
        .drawn_with(80, &pictures, Takes::NoAnswer)
        .expect("it is drawn");
    assert!(
        drawn.rows[0].iter().any(|span| span.content == "North"),
        "{:?}",
        drawn.rows
    );
    let pictured: Vec<usize> = drawn
        .rows
        .iter()
        .enumerate()
        .filter(|(_, spans)| {
            spans
                .iter()
                .any(|span| span.content.starts_with('\u{10EEEE}'))
        })
        .map(|(row, _)| row)
        .collect();
    assert!(!pictured.is_empty(), "{:?}", drawn.rows);
    assert_eq!(
        drawn
            .placed
            .iter()
            .map(|(row, _, _)| *row)
            .collect::<Vec<_>>(),
        pictured
    );
    for (row, span, _) in &drawn.placed {
        assert!(
            drawn.rows[*row][*span].content.starts_with('\u{10EEEE}'),
            "{:?}",
            drawn.rows[*row]
        );
    }
}

/// An image links only to a web address with a host. A local file, a
/// script, an address with no host and a relative path leave the line
/// holding its description alone.
#[test]
fn an_image_links_only_to_a_web_address_with_a_host() {
    let drawn = |url: &str| {
        let components = vec![json!({
            "id": "root",
            "component": "Image",
            "url": url,
            "description": "North berth",
        })];
        let drawn = read(&stored("ark-7d3", components), "ark-7d3")
            .and_then(|surface| surface.drawn(60, Takes::NoAnswer))
            .expect("it is drawn");
        let row: String = drawn.rows[0]
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        (row, drawn.links.len())
    };
    assert_eq!(
        drawn(" HTTPS://charts.example.org/n.png\n"),
        (
            "▣ North berth HTTPS://charts.example.org/n.png".to_string(),
            1
        )
    );
    for url in [
        "https://charts.example.org:8443/n.png",
        "https://charts.example.org:/n.png",
        "https://skipper@charts.example.org/n.png",
        "https://10.0.0.7/n.png",
        "http://127.1:8080/n.png",
        "https://10.0.0.0x7/n.png",
        "https://0x7F.1/n.png",
        "https://017.0.0.1/n.png",
        "https://4294967295/n.png",
        "https://10.0.0.7./n.png",
        "https://10.0.0x/n.png",
        "https://[2001:db8::1]:8443/n.png",
        "https://kai.example.org./n.png",
        "https://charts.0xample/n.png",
        "https://ch%61rts.example.org/n.png",
    ] {
        assert_eq!(drawn(url).1, 1, "{url}");
    }
    for url in [
        "file:///home/skipper/chart.png",
        "javascript:alert(1)",
        "https:charts.example.org/n.png",
        "https:///n.png",
        "https://:443/n.png",
        "https://skipper@/n.png",
        "https://skipper@:443/n.png",
        "https://charts.example.org:notaport/n.png",
        "https://charts.example.org:65536/n.png",
        "https://charts.example.org:-1/n.png",
        "https://charts example.org/n.png",
        "https://charts|example.org/n.png",
        "https://charts.example.org%/n.png",
        "https://charts%2Fexample.org/n.png",
        "https://charts%25.example.org/n.png",
        "https://charts.%FF.example.org/n.png",
        "https://999.1.1.%31/n.png",
        "https://999.1.1.1/n.png",
        "https://4294967296/n.png",
        "https://1.2.3.4.5/n.png",
        "https://08.1.1.1/n.png",
        "https://10..7/n.png",
        "https://10.0x100.0.1/n.png",
        "https://charts.0x/n.png",
        "https://[2001:db8::1/n.png",
        "https://[charts.example.org]/n.png",
        "https://[2001:db8::1]8443/n.png",
        "//charts.example.org/n.png",
        "charts/n.png",
        "data:image/png;base64,iVBORw0KGgo=",
    ] {
        assert_eq!(drawn(url), ("▣ North berth".to_string(), 0), "{url}");
    }
}

/// A surface stored for `bead` from `components` and an empty data model.
fn stored(bead: &str, components: Vec<Value>) -> String {
    json!({"version": "1.0", "createSurface": {
        "surfaceId": bead,
        "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
        "components": components,
    }})
    .to_string()
}

/// A Text's link reference definitions draw no rows, so a Text holding many
/// of them is not too large for the rows its source would take written out.
#[test]
fn a_text_is_charged_for_the_rows_it_draws_not_the_lines_of_its_source() {
    let definitions: String = (0..120_000).map(|n| format!("[r{n}]: /x\n")).collect();
    let text = format!("Fell.\n\n{definitions}");
    let components = vec![json!({"id": "root", "component": "Text", "text": text})];
    let surface = read(&stored("ark-7d3", components), "ark-7d3").expect("it reads");
    let drawn = surface
        .drawn(1, Takes::NoAnswer)
        .expect("it is not too large");
    assert_eq!(drawn.rows.len(), "Fell.".len());
}

/// Seven Columns, each naming the one below it ten times over a Divider, so
/// a surface of eight components expands into ten million.
fn multiplied_tenfold_seven_deep() -> Vec<Value> {
    let mut components = vec![json!({"id": "l7", "component": "Divider"})];
    for level in 0..7 {
        let id = if level == 0 {
            "root".to_string()
        } else {
            format!("l{level}")
        };
        components.push(json!({
            "id": id,
            "component": "Column",
            "children": vec![format!("l{}", level + 1); 10],
        }));
    }
    components
}

/// Each level draws the one below it ten times, so seven levels would draw
/// ten million components. The window refuses it as too large on reading,
/// before it draws any part of it.
#[test]
fn a_surface_that_multiplies_its_components_past_the_cap_is_too_large() {
    assert_eq!(
        read(
            &stored("ark-7d3", multiplied_tenfold_seven_deep()),
            "ark-7d3",
        )
        .err(),
        Some(Refusal::TooLarge)
    );
}

/// The page refuses the same surface before the reader's browser tries to
/// draw ten million elements.
#[test]
fn a_surface_that_multiplies_its_components_past_the_pages_cap_is_too_large_on_the_page() {
    let surface = stored("ark-7d3", multiplied_tenfold_seven_deep());
    assert_eq!(on_the_page(&surface, "ark-7d3"), Err(Refusal::TooLarge));
}

/// A surface of a List over `rows`, whose template is the component `row`,
/// and which also holds `components`.
fn listed(rows: Vec<Value>, components: Vec<Value>) -> String {
    let mut all = vec![
        json!({"id": "root", "component": "List", "children": {"componentId": "row", "path": "/rows"}}),
    ];
    all.extend(components);
    json!({"version": "1.0", "createSurface": {
        "surfaceId": "ark-7d3",
        "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
        "components": all,
        "dataModel": {"rows": rows},
    }})
    .to_string()
}

/// A surface expanding into exactly as many components as the page draws is
/// drawn, and one more is too large. A template's component counts once for
/// each item of the list it reads.
#[test]
fn the_page_draws_as_many_components_as_its_cap_and_no_more() {
    let divided = |items: usize| {
        listed(
            vec![json!(0); items],
            vec![json!({"id": "row", "component": "Divider"})],
        )
    };
    // The List, then a Divider for each item.
    assert_eq!(on_the_page(&divided(MOST_DRAWN - 1), "ark-7d3"), Ok(()));
    assert_eq!(
        on_the_page(&divided(MOST_DRAWN), "ark-7d3"),
        Err(Refusal::TooLarge)
    );
}

/// A template inside a template reads its list from the item it is drawn
/// for, and each of that list's items counts too.
#[test]
fn the_page_counts_a_nested_templates_items_from_the_item_it_is_drawn_for() {
    let marked = |items: usize| {
        listed(
            vec![json!({"marks": [0, 0, 0]}); items],
            vec![
                json!({"id": "row", "component": "Row", "children": {"componentId": "mark", "path": "marks"}}),
                json!({"id": "mark", "component": "Divider"}),
            ],
        )
    };
    // The List, then a Row and its three marks for each item.
    let most = (MOST_DRAWN - 1) / 4;
    assert_eq!(on_the_page(&marked(most), "ark-7d3"), Ok(()));
    assert_eq!(
        on_the_page(&marked(most + 1), "ark-7d3"),
        Err(Refusal::TooLarge)
    );
}

/// The page reads a template's list where A2UI's renderer reads it, where an
/// empty segment names nothing and `.` names the item the template is drawn
/// for, so neither spelling takes a surface past the cap.
#[test]
fn the_page_reads_a_templates_list_where_a2uis_renderer_reads_it() {
    for path in ["/rows/", "//rows"] {
        let mut surface: Value = serde_json::from_str(&listed(
            vec![json!(0); MOST_DRAWN],
            vec![json!({"id": "row", "component": "Divider"})],
        ))
        .expect("JSON");
        surface["createSurface"]["components"][0]["children"]["path"] = path.into();
        assert_eq!(
            on_the_page(&surface.to_string(), "ark-7d3"),
            Err(Refusal::TooLarge),
            "{path}"
        );
    }
    let dotted = listed(
        vec![json!([0, 0, 0]); MOST_DRAWN / 4 + 1],
        vec![
            json!({"id": "row", "component": "Row", "children": {"componentId": "mark", "path": "."}}),
            json!({"id": "mark", "component": "Divider"}),
        ],
    );
    assert_eq!(on_the_page(&dotted, "ark-7d3"), Err(Refusal::TooLarge));
}

/// An input that could lengthen a list a template draws would let the
/// reader grow the surface past the cap, so both viewers refuse it. One
/// writing inside an item the list already holds lengthens nothing, as a
/// CheckBox on each row does, and nor does a single choice writing its one
/// item over a list that holds one already. A picker the window cannot read
/// is refused for that before its list is looked at.
#[test]
fn a_surface_whose_input_could_lengthen_a_list_a_template_draws_is_refused() {
    let with_all = |inputs: Vec<Value>, model: &Value| {
        let named: Vec<String> = (0..inputs.len()).map(|at| format!("input{at}")).collect();
        let children: Vec<&str> = ["list"]
            .into_iter()
            .chain(named.iter().map(String::as_str))
            .collect();
        let mut components = vec![
            json!({"id": "root", "component": "Column", "children": children}),
            json!({"id": "list", "component": "List", "children": {"componentId": "row", "path": "/rows"}}),
            json!({"id": "row", "component": "Text", "text": {"@path": "seen"}}),
        ];
        for (mut input, id) in inputs.into_iter().zip(named) {
            input["id"] = id.into();
            components.push(input);
        }
        on_the_page(
            &stored_with("ark-7d3", components, model.clone()),
            "ark-7d3",
        )
    };
    let with = |input: Value, model: &Value| with_all(vec![input], model);
    let two = json!({"rows": [{"seen": false}, {"seen": true}]});
    let field =
        |at: &str| json!({"component": "TextField", "label": "Mark", "value": {"@path": at}});
    let choice = |variant: &str| {
        json!({"component": "ChoicePicker", "variant": variant,
               "options": [{"label": "Tide", "value": "tide"}],
               "value": {"@path": "/rows"}})
    };
    assert_eq!(with(choice("multipleSelection"), &two), Err(Refusal::Grows));
    assert_eq!(with(choice("several"), &two), Err(Refusal::Malformed));
    let chosen = json!({"rows": ["tide"]});
    assert_eq!(with(choice("multipleSelection"), &chosen), Ok(()));
    let mut more = choice("multipleSelection");
    more["options"] = json!([{"label": "Tide", "value": "tide"}, {"label": "Ebb", "value": "ebb"}]);
    assert_eq!(with(more, &chosen), Err(Refusal::Grows));
    let mut read = choice("multipleSelection");
    read["options"] = json!({"@path": "/offered"});
    assert_eq!(with(read, &chosen), Err(Refusal::Malformed));
    assert_eq!(
        with_all(vec![choice("multipleSelection"), field("/rows/0")], &chosen),
        Err(Refusal::Grows)
    );
    assert_eq!(
        with_all(vec![choice("multipleSelection"), field("/rows")], &chosen),
        Err(Refusal::Grows)
    );
    assert_eq!(
        with_all(vec![choice("multipleSelection"), field("/")], &chosen),
        Err(Refusal::Grows)
    );
    assert_eq!(
        with_all(vec![choice("multipleSelection"), field("/rowsy")], &chosen),
        Ok(())
    );
    let mut numbered = choice("multipleSelection");
    numbered["options"] = json!([{"label": "Tide", "value": "tide"}, {"label": "Ebb", "value": 7}]);
    assert_eq!(with(numbered, &chosen), Err(Refusal::Malformed));
    assert_eq!(with(choice("mutuallyExclusive"), &two), Ok(()));
    assert_eq!(
        with(choice("mutuallyExclusive"), &json!({"rows": []})),
        Err(Refusal::Grows)
    );
    assert_eq!(
        with(choice("mutuallyExclusive"), &json!({"rows": "tide"})),
        Err(Refusal::Grows)
    );
    assert_eq!(with(field("/rows/2/seen"), &two), Err(Refusal::Grows));
    assert_eq!(with(field("/rows//5"), &two), Err(Refusal::Grows));
    assert_eq!(with(field("/rows/2"), &json!({})), Err(Refusal::Grows));
    assert_eq!(
        with(field("/rows/0"), &json!({"rows": null})),
        Err(Refusal::Grows)
    );
    assert_eq!(with(field("/rows/1/seen"), &two), Ok(()));
    assert_eq!(with(field("/rows"), &two), Ok(()));
    assert_eq!(with(field("/rowsy/9"), &two), Ok(()));
}

/// A Card's, a Button's, a tab's and a Modal's child each expand where they
/// are drawn, so each multiplies the surface as a layout's children do.
#[test]
fn every_child_the_basic_catalog_names_counts_on_the_page() {
    for (component, written) in [
        ("Card", json!({"child": "l0"})),
        (
            "Button",
            json!({"child": "l0", "action": {"event": {"name": "go"}}}),
        ),
        ("Tabs", json!({"tabs": [{"title": "Tide", "child": "l0"}]})),
        ("Modal", json!({"trigger": "l0", "content": "l7"})),
        ("Modal", json!({"trigger": "l7", "content": "l0"})),
    ] {
        let mut components = multiplied_tenfold_seven_deep();
        let chain = components
            .iter_mut()
            .find(|c| c["id"] == "root")
            .expect("a root");
        chain["id"] = "l0".into();
        let mut root = json!({"id": "root", "component": component});
        root.as_object_mut()
            .expect("an object")
            .extend(written.as_object().expect("an object").clone());
        components.push(root);
        assert_eq!(
            on_the_page(&stored("ark-7d3", components), "ark-7d3"),
            Err(Refusal::TooLarge),
            "{component}"
        );
    }
}

/// A component drawn inside itself would be drawn for ever, and a child no
/// component answers to cannot be drawn at all, so either is malformed on
/// the page, as in the terminal.
#[test]
fn a_surface_drawing_a_component_inside_itself_or_naming_a_missing_child_is_malformed_on_the_page()
{
    for components in [
        vec![
            json!({"id": "root", "component": "Column", "children": ["inner"]}),
            json!({"id": "inner", "component": "Card", "child": "root"}),
        ],
        vec![json!({"id": "root", "component": "Column", "children": ["gone"]})],
    ] {
        assert_eq!(
            on_the_page(&stored("ark-7d3", components), "ark-7d3"),
            Err(Refusal::Malformed)
        );
    }
}

/// Every item of a list binds a large value in the data model. Each binding
/// pays for what it copies, so the drawing runs out rather than copying the
/// value once for every item.
#[test]
fn a_surface_that_copies_a_large_value_for_every_item_is_too_large() {
    let message = json!({"version": "1.0", "createSurface": {
        "surfaceId": "ark-7d3",
        "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
        "components": [
            {"id": "root", "component": "List", "children": {"componentId": "tick", "path": "/items"}},
            {"id": "tick", "component": "CheckBox", "label": "Seen", "value": {"@path": "/silt"}},
        ],
        "dataModel": {"items": vec![0; 1000], "silt": "x".repeat(100_000)},
    }});
    let surface = read(&message.to_string(), "ark-7d3").expect("it reads");
    assert_eq!(
        surface.drawn(60, Takes::NoAnswer).err(),
        Some(Refusal::TooLarge)
    );
}

/// `@index` is the item's place in the list a template draws, and there
/// is no place for it to give outside one, so the surface is malformed.
#[test]
fn an_index_is_the_items_place_in_its_list_and_malformed_outside_one() {
    let numbered =
        json!({"@call": "formatString", "args": {"value": "${@index(offset:1)}. ${name}"}});
    let listed = stored_with(
        "ark-7d3",
        vec![
            json!({"id": "root", "component": "List", "children": {"componentId": "berth", "path": "/berths"}}),
            json!({"id": "berth", "component": "Text", "text": numbered}),
        ],
        json!({"berths": [{"name": "North"}, {"name": "South"}]}),
    );
    assert_eq!(
        drawn_rows(&listed, 40),
        Ok(vec!["1. North".to_string(), "2. South".to_string()])
    );
    let in_template = json!({"@call": "formatString", "args": {"value": "${@index()}"}});
    // Every argument of a call is evaluated, as A2UI's reference renderer
    // evaluates them, whether or not the call needs it.
    for index in [
        json!({"@call": "@index"}),
        in_template.clone(),
        json!({"@call": "or", "args": {"values": [true, {"@call": "@index"}]}}),
        json!({"@call": "and", "args": {"values": [false, {"@call": "@index"}]}}),
        json!({"@call": "pluralize", "args": {"value": 1, "one": "berth", "few": in_template, "other": "berths"}}),
    ] {
        let alone = stored(
            "ark-7d3",
            vec![json!({"id": "root", "component": "Text", "text": index})],
        );
        assert_eq!(drawn_rows(&alone, 40), Err(Refusal::Malformed), "{index}");
    }
}

/// Components nested deeper than the terminal draws are too large, and are
/// refused as they are read.
#[test]
fn a_surface_nested_too_deep_is_too_large() {
    let deepest = 100;
    let mut components: Vec<Value> = (0..deepest)
        .map(|level| {
            let id = if level == 0 {
                "root".to_string()
            } else {
                format!("c{level}")
            };
            json!({"id": id, "component": "Card", "child": format!("c{}", level + 1)})
        })
        .collect();
    components.push(json!({"id": format!("c{deepest}"), "component": "Divider"}));
    assert_eq!(
        read(&stored("ark-7d3", components), "ark-7d3"),
        Err(Refusal::TooLarge)
    );
}

/// A `formatString` template read from the data model can call a function
/// that reading the surface could not see. The catalog does not document
/// it, so the surface falls back as it would for one written in place.
#[test]
fn a_template_from_the_data_model_calling_an_undocumented_function_falls_back() {
    let message = json!({"version": "1.0", "createSurface": {
        "surfaceId": "ark-7d3",
        "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
        "components": [
            {"id": "root", "component": "Text", "text": {"@call": "formatString", "args": {"value": {"@path": "/said"}}}},
        ],
        "dataModel": {"said": "Tide at ${tideAt(berth: 'north')}"},
    }});
    let surface = read(&message.to_string(), "ark-7d3").expect("it reads");
    assert_eq!(
        surface.drawn(60, Takes::NoAnswer).err(),
        Some(Refusal::AgentFunction("tideAt".to_string()))
    );
}

/// A property the catalog types as a string, a binding or a call cannot be
/// an object that is none of them.
#[test]
fn a_property_that_is_an_object_but_no_binding_or_call_is_malformed() {
    let components = vec![json!({"id": "root", "component": "Text", "text": {"said": "Ebb"}})];
    assert_eq!(
        read(&stored("ark-7d3", components), "ark-7d3").err(),
        Some(Refusal::Malformed)
    );
}

/// A long text the budget can pay for is drawn whole: its bytes cost one for
/// every sixteen, not sixteen for every one.
#[test]
fn a_long_text_within_the_budget_is_drawn() {
    let components =
        vec![json!({"id": "root", "component": "Text", "text": "silt ".repeat(200_000)})];
    let surface = read(&stored("ark-7d3", components), "ark-7d3").expect("it reads");
    let drawn = surface.drawn(200, Takes::NoAnswer).expect("it is drawn");
    assert_eq!(drawn.rows.len(), 5_000);
}

/// A text that would wrap to more rows than the drawing has left is too
/// large before a row of it is made.
#[test]
fn a_text_that_would_wrap_past_the_budget_is_too_large() {
    let components =
        vec![json!({"id": "root", "component": "Text", "text": "silt".repeat(300_000)})];
    let surface = read(&stored("ark-7d3", components), "ark-7d3").expect("it reads");
    assert_eq!(
        surface.drawn(1, Takes::NoAnswer).err(),
        Some(Refusal::TooLarge)
    );
}

/// Each option of a choice fits the budget on its own, but together they
/// would wrap to more rows than the drawing has left, so the choice is too
/// large before every option is wrapped.
#[test]
fn a_choice_whose_options_together_wrap_past_the_budget_is_too_large() {
    let options: Vec<Value> = (0..2_000)
        .map(|n| json!({"label": {"@path": "/berth"}, "value": n.to_string()}))
        .collect();
    let message = json!({"version": "1.0", "createSurface": {
        "surfaceId": "ark-7d3",
        "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
        "components": [
            {"id": "root", "component": "ChoicePicker", "options": options, "value": []},
        ],
        "dataModel": {"berth": "x".repeat(2_000)},
    }});
    let surface = read(&message.to_string(), "ark-7d3").expect("it reads");
    assert_eq!(
        surface.drawn(4, Takes::NoAnswer).err(),
        Some(Refusal::TooLarge)
    );
}

/// Each option's value is read to look it up among the values chosen, so
/// it is paid for as a text resolved is, and a list that repeats a choice
/// whose values are long is too large even where its labels are short.
#[test]
fn a_list_of_choices_with_long_values_is_too_large() {
    let options: Vec<Value> = (0..10)
        .map(|n| json!({"label": "B", "value": format!("{}{n}", "x".repeat(20_000))}))
        .collect();
    let listed = stored_with(
        "ark-7d3",
        vec![
            json!({"id": "root", "component": "List", "children": {"componentId": "berth", "path": "/berths"}}),
            json!({"id": "berth", "component": "ChoicePicker", "options": options, "value": {"@path": "/chosen"}}),
        ],
        json!({"berths": vec![json!({}); 1_000], "chosen": ["x"]}),
    );
    assert_eq!(drawn_rows(&listed, 40), Err(Refusal::TooLarge));
}

/// A Row lays one tall child beside many short ones, and every cell beside
/// the tall one is laid out, whether or not anything is in it. The cells
/// are paid for, so the drawing runs out before it lays them all.
#[test]
fn a_row_whose_cells_cost_more_than_the_budget_is_too_large() {
    let short: Vec<String> = (0..120).map(|n| format!("s{n}")).collect();
    let children = [vec!["tall".to_string()], short.clone()].concat();
    let mut components = vec![
        json!({"id": "root", "component": "Row", "children": children}),
        json!({"id": "tall", "component": "List", "children": {"componentId": "tick", "path": "/items"}}),
        json!({"id": "tick", "component": "Text", "text": "a"}),
    ];
    components.extend(
        short
            .iter()
            .map(|id| json!({"id": id, "component": "Text", "text": "a"})),
    );
    let message = json!({"version": "1.0", "createSurface": {
        "surfaceId": "ark-7d3",
        "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
        "components": components,
        "dataModel": {"items": vec![0; 9_000]},
    }});
    let surface = read(&message.to_string(), "ark-7d3").expect("it reads");
    assert_eq!(
        surface.drawn(400, Takes::NoAnswer).err(),
        Some(Refusal::TooLarge)
    );
}

/// A property the catalog gives a fixed set of choices takes one of them,
/// and a surface naming any other is malformed rather than drawn as the
/// default.
#[test]
fn a_property_naming_a_choice_the_catalog_does_not_offer_is_malformed() {
    let wrong = [
        json!({"id": "root", "component": "List", "children": [], "direction": "diagonal"}),
        json!({"id": "root", "component": "Text", "text": "Ebb", "variant": "h1"}),
        json!({"id": "root", "component": "Divider", "axis": "sideways"}),
        json!({"id": "root", "component": "Image", "url": "https://charts.example.org/n.png", "fit": 3}),
    ];
    for component in wrong {
        assert_eq!(
            read(&stored("ark-7d3", vec![component.clone()]), "ark-7d3").err(),
            Some(Refusal::Malformed),
            "{component}"
        );
    }
}

/// Each property takes the literal the basic catalog types it as, or a
/// binding or a call, and a surface giving it anything else is malformed.
#[test]
fn a_property_given_a_literal_of_the_wrong_type_is_malformed() {
    let wrong = [
        json!({"id": "root", "component": "Text", "text": null}),
        json!({"id": "root", "component": "Text", "text": 4}),
        json!({"id": "root", "component": "CheckBox", "label": "Moored", "value": "yes"}),
        json!({"id": "root", "component": "ChoicePicker", "options": [], "value": [1]}),
        json!({"id": "root", "component": "Image", "url": "https://charts.example.org/n.png", "description": false}),
    ];
    for component in wrong {
        assert_eq!(
            read(&stored("ark-7d3", vec![component.clone()]), "ark-7d3").err(),
            Some(Refusal::Malformed),
            "{component}"
        );
    }
}

/// A Button's action is an event with a name, or a call, and nothing else.
#[test]
fn a_button_whose_action_is_neither_an_event_nor_a_call_is_malformed() {
    let label = json!({"id": "said", "component": "Text", "text": "Noted"});
    let button = |action: Value| json!({"id": "root", "component": "Button", "child": "said", "action": action});
    for action in [
        Value::Null,
        json!({}),
        json!({"event": {"context": {}}}),
        json!({"event": {"name": "noted", "context": [1]}}),
        json!({"event": {"name": "noted", "usermessage": "Noted"}}),
        json!({"event": {"name": "noted"}, "tide": 1}),
        json!({"functionCall": {"@call": "openUrl", "args": {"url": "https://charts.example.org"}}, "tide": 1}),
        json!({"event": {"name": "noted", "userMessage": 4}}),
        json!({"functionCall": {"@path": "/url"}}),
        json!({"event": {"name": "noted"}, "functionCall": {"@call": "openUrl"}}),
    ] {
        assert_eq!(
            read(
                &stored("ark-7d3", vec![button(action.clone()), label.clone()]),
                "ark-7d3"
            )
            .err(),
            Some(Refusal::Malformed),
            "{action}"
        );
    }
}

/// An image's description is drawn as one paragraph, each run of white
/// space and control characters in it a single space, so nothing in it
/// reaches the terminal as a command.
#[test]
fn an_image_description_of_several_lines_is_drawn_as_one_paragraph() {
    let drawn = |url: &str, width: usize| {
        let components = vec![json!({
            "id": "root",
            "component": "Image",
            "url": url,
            "description": "North\n\tberth\u{7}",
        })];
        let drawn = read(&stored("ark-7d3", components), "ark-7d3")
            .and_then(|surface| surface.drawn(width, Takes::NoAnswer))
            .expect("it is drawn");
        let row: String = drawn.rows[0]
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        let openable = drawn.links.iter().all(|(row, span, to)| {
            crate::view::fitted::openable(&drawn.rows[*row][*span].content, to)
        });
        (row, drawn.links.len(), openable)
    };
    assert_eq!(
        drawn("https://charts.example.org/n.png", 60),
        (
            "▣ North berth https://charts.example.org/n.png".to_string(),
            1,
            true
        )
    );
    assert_eq!(
        drawn("https://charts.example.org/n.png", 20),
        ("▣ North berth".to_string(), 1, true)
    );
}

/// `openUrl` takes an address as A2UI's reference renderer checks one: text
/// that holds no space once trimmed, relative or not, or a binding or a
/// call.
#[test]
fn a_call_to_open_an_address_that_holds_a_space_is_malformed() {
    let label = json!({"id": "said", "component": "Text", "text": "Chart"});
    let opening = |url: Value| {
        let action = json!({"functionCall": {"@call": "openUrl", "args": {"url": url}}});
        let button =
            json!({"id": "root", "component": "Button", "child": "said", "action": action});
        read(&stored("ark-7d3", vec![button, label.clone()]), "ark-7d3").err()
    };
    for url in [
        json!("https://charts.example.org/n.png"),
        json!(" charts/n.png\n"),
        json!({"@path": "/chart"}),
    ] {
        assert_eq!(opening(url.clone()), None, "{url}");
    }
    for url in [
        json!(""),
        json!(" \u{FEFF}"),
        json!("charts/north berth.png"),
        json!("a\u{3000}b"),
    ] {
        assert_eq!(opening(url.clone()), Some(Refusal::Malformed), "{url}");
    }
    assert_eq!(opening(json!("charts/\u{85}n.png")), None);
}

/// A component drawn inside itself would draw for ever, so the surface is
/// not one whole surface.
#[test]
fn a_surface_whose_components_loop_is_malformed() {
    let components = vec![
        json!({"id": "root", "component": "Card", "child": "inner"}),
        json!({"id": "inner", "component": "Card", "child": "root"}),
    ];
    assert_eq!(
        read(&stored("ark-7d3", components), "ark-7d3"),
        Err(Refusal::Malformed)
    );
}

/// A Button calling a function other than `openUrl` does nothing a reader
/// can see, so no press reaches it, even on a bead that takes an answer.
#[test]
fn a_button_calling_any_other_function_is_greyed() {
    let components = vec![
        json!({"id": "root", "component": "Button", "child": "said",
               "action": {"functionCall": {"@call": "formatString", "args": {"value": "north"}}}}),
        json!({"id": "said", "component": "Text", "text": "Chart"}),
    ];
    let drawn = read(&stored("ark-7d3", components), "ark-7d3")
        .and_then(|surface| surface.drawn(40, Takes::Answers))
        .expect("it is drawn");
    assert!(drawn.pressable.is_empty(), "no press reaches the Button");
    let tones: Vec<_> = drawn.rows[0].iter().map(|span| span.style).collect();
    assert!(
        tones.iter().all(|tone| *tone == palette::QUIET),
        "{tones:?}"
    );
}

/// A bordered Button whose label wraps keeps its brackets: the first row
/// opens them and the last closes them.
#[test]
fn a_button_whose_label_wraps_keeps_its_brackets() {
    let components = vec![
        json!({"id": "root", "component": "Button", "child": "said", "action": {"event": {"name": "dredge"}}}),
        json!({"id": "said", "component": "Text", "text": "Dredge the north berth"}),
    ];
    let drawn = read(&stored("ark-7d3", components), "ark-7d3")
        .and_then(|surface| surface.drawn(14, Takes::NoAnswer))
        .expect("it is drawn");
    let rows: Vec<String> = drawn
        .rows
        .iter()
        .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
        .collect();
    assert_eq!(rows, ["[ Dredge the", "  north", "  berth ]"]);
}

/// A primary Button is drawn in the tone the page fills one with, and a
/// default Button beside it in the window's own.
#[test]
fn a_primary_button_stands_out_from_a_default_one() {
    let button = |id: &str, variant: &str| {
        json!({"id": id, "component": "Button", "child": format!("{id}-said"),
               "variant": variant, "action": {"event": {"name": id}}})
    };
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["moor", "cast-off"]}),
        button("moor", "primary"),
        json!({"id": "moor-said", "component": "Text", "text": "Moor"}),
        button("cast-off", "default"),
        json!({"id": "cast-off-said", "component": "Text", "text": "Cast off"}),
    ];
    let drawn = read(&stored("ark-7d3", components), "ark-7d3")
        .and_then(|surface| surface.drawn(40, Takes::Answers))
        .expect("it is drawn");
    let toned: Vec<(String, Vec<_>)> = drawn
        .rows
        .iter()
        .filter(|row| !row.is_empty())
        .map(|row| {
            let text = row.iter().map(|span| span.content.as_ref()).collect();
            let mut tones: Vec<_> = row.iter().map(|span| span.style).collect();
            tones.dedup();
            (text, tones)
        })
        .collect();
    assert_eq!(
        toned,
        [
            ("[ Moor ]".to_string(), vec![palette::PRIMARY]),
            (
                "[ Cast off ]".to_string(),
                vec![ratatui::style::Style::default()]
            ),
        ]
    );
}

/// The options a `createSurface` message may carry must have the types A2UI
/// gives them, though the window uses none of them.
#[test]
fn a_surface_whose_options_have_the_wrong_types_is_malformed() {
    let with = |key: &str, value: Value| {
        let mut message: Value = serde_json::from_str(&stored(
            "ark-7d3",
            vec![json!({"id": "root", "component": "Divider"})],
        ))
        .expect("it is JSON");
        message["createSurface"][key] = value;
        read(&message.to_string(), "ark-7d3").err()
    };
    assert_eq!(with("sendDataModel", json!(true)), None);
    assert_eq!(with("metadata", json!({"extensions": {"tide": 1}})), None);
    for (key, value) in [
        ("sendDataModel", json!("yes")),
        ("metadata", json!("berth")),
        ("metadata", json!({"tide": 1})),
        ("metadata", json!({"extensions": [1]})),
    ] {
        assert_eq!(
            with(key, value.clone()),
            Some(Refusal::Malformed),
            "{key}: {value}"
        );
    }
}

/// A surface stored for `bead` from `components` and the data model `model`.
fn stored_with(bead: &str, components: Vec<Value>, model: Value) -> String {
    let mut message: Value = serde_json::from_str(&stored(bead, components)).expect("it is JSON");
    message["createSurface"]["dataModel"] = model;
    message.to_string()
}

/// The rows `stored` draws for `ark-7d3` in `width` columns, as text.
fn drawn_rows(stored: &str, width: usize) -> Result<Vec<String>, Refusal> {
    read(stored, "ark-7d3")
        .and_then(|surface| surface.drawn(width, Takes::NoAnswer))
        .map(|drawn| {
            drawn
                .rows
                .iter()
                .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
                .collect()
        })
}

/// A CheckBox whose value is the basic catalog's `not`, `and` or `or` shows
/// what the call works out to.
#[test]
fn a_checkbox_valued_by_a_logic_function_shows_what_it_works_out_to() {
    let checkbox = |id: &str, label: &str, value: Value| json!({"id": id, "component": "CheckBox", "label": label, "value": value});
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["clear", "both", "either", "neither"]}),
        checkbox(
            "clear",
            "Clear",
            json!({"@call": "not", "args": {"value": {"@path": "/silted"}}}),
        ),
        checkbox(
            "both",
            "Both",
            json!({"@call": "and", "args": {"values": [true, {"@path": "/surveyed"}]}}),
        ),
        checkbox(
            "either",
            "Either",
            json!({"@call": "or", "args": {"values": [false, {"@path": "/surveyed"}]}}),
        ),
        checkbox(
            "neither",
            "Neither",
            json!({"@call": "or", "args": {"values": [false, {"@path": "/silted"}]}}),
        ),
    ];
    let rows = drawn_rows(
        &stored_with(
            "ark-7d3",
            components,
            json!({"silted": false, "surveyed": true}),
        ),
        60,
    )
    .expect("it is drawn");
    let rows: Vec<&str> = rows
        .iter()
        .map(String::as_str)
        .filter(|row| !row.is_empty())
        .collect();
    assert_eq!(rows, ["☑ Clear", "☑ Both", "☑ Either", "☐ Neither"]);
}

/// A CheckBox whose value is one of the basic catalog's validation
/// functions shows what the check works out to, as a logic function's
/// argument too. A pattern that compiles larger than the terminal allows
/// matches nothing, though it would match any value.
#[test]
fn a_checkbox_valued_by_a_validation_function_shows_what_it_works_out_to() {
    let checks = [
        (
            "Named",
            json!({"@call": "required", "args": {"value": {"@path": "/vessel"}}}),
            true,
        ),
        (
            "Unnamed",
            json!({"@call": "required", "args": {"value": {"@path": "/unnamed"}}}),
            false,
        ),
        (
            "Unlisted",
            json!({"@call": "required", "args": {"value": {"@path": "/nowhere"}}}),
            false,
        ),
        (
            "Blank",
            json!({"@call": "not", "args": {"value": {"@call": "required", "args": {"value": {"@path": "/unnamed"}}}}}),
            true,
        ),
        (
            "Long enough",
            json!({"@call": "length", "args": {"value": {"@path": "/vessel"}, "min": 3, "max": 20}}),
            true,
        ),
        (
            "Short",
            json!({"@call": "length", "args": {"value": {"@path": "/vessel"}, "max": 3}}),
            false,
        ),
        (
            "Deep",
            json!({"@call": "numeric", "args": {"value": {"@path": "/depth"}, "min": 5}}),
            true,
        ),
        (
            "Shallow",
            json!({"@call": "numeric", "args": {"value": {"@path": "/depth"}, "max": 5}}),
            false,
        ),
        (
            "Permitted",
            json!({"@call": "regex", "args": {"value": {"@path": "/permit"}, "pattern": "^MP-\\d{4}$"}}),
            true,
        ),
        (
            "Unpermitted",
            json!({"@call": "regex", "args": {"value": {"@path": "/vessel"}, "pattern": "^MP-"}}),
            false,
        ),
        (
            "Sprawling",
            json!({"@call": "regex", "args": {"value": {"@path": "/vessel"}, "pattern": "(?:a{100}){100}|^"}}),
            false,
        ),
        (
            "Reachable",
            json!({"@call": "email", "args": {"value": {"@path": "/harbour"}}}),
            true,
        ),
        (
            "Unreachable",
            json!({"@call": "email", "args": {"value": {"@path": "/vessel"}}}),
            false,
        ),
    ];
    let mut components = vec![json!({
        "id": "root",
        "component": "Column",
        "children": checks.iter().map(|(label, _, _)| *label).collect::<Vec<_>>(),
    })];
    components.extend(checks.iter().map(|(label, value, _)| {
        json!({"id": label, "component": "CheckBox", "label": label, "value": value})
    }));
    let model = json!({
        "vessel": "Kittiwake",
        "unnamed": "",
        "depth": 7,
        "permit": "MP-0042",
        "harbour": "berths@harbour.example.org",
    });
    let rows = drawn_rows(&stored_with("ark-7d3", components, model), 60).expect("it is drawn");
    let rows: Vec<&str> = rows
        .iter()
        .map(String::as_str)
        .filter(|row| !row.is_empty())
        .collect();
    let expected: Vec<String> = checks
        .iter()
        .map(|(label, _, holds)| format!("{} {label}", if *holds { "☑" } else { "☐" }))
        .collect();
    assert_eq!(rows, expected);
}

/// A validation function works out to a result, valid or not and why, as
/// A2UI's reference renderer writes it, and text shows that result as JSON,
/// its keys in alphabetical order.
#[test]
fn text_shows_a_validation_functions_result() {
    let path = |at: &str| json!({"@path": at});
    let invalid = |message: &str| format!(r#"{{"message":"{message}","valid":false}}"#);
    let valid = r#"{"valid":true}"#.to_string();
    let not_an_address = r#"{"code":"INVALID_EMAIL","message":"Please enter a valid email address (e.g. user@example.com).","severity":"error","valid":false}"#.to_string();
    let checks = [
        (
            json!({"@call": "required", "args": {"value": path("/vessel")}}),
            valid.clone(),
        ),
        (
            json!({"@call": "required", "args": {"value": path("/unnamed")}}),
            invalid("This field is required."),
        ),
        (
            json!({"@call": "length", "args": {"value": path("/vessel"), "min": 10, "max": 3}}),
            invalid("Minimum length is 10."),
        ),
        (
            json!({"@call": "length", "args": {"value": path("/vessel"), "max": 3}}),
            invalid("Maximum length is 3."),
        ),
        (
            json!({"@call": "length", "args": {"value": path("/depth"), "min": 1}}),
            invalid("Minimum length is 1."),
        ),
        (
            json!({"@call": "numeric", "args": {"value": path("/depth"), "max": 5}}),
            invalid("Maximum value is 5."),
        ),
        (
            json!({"@call": "numeric", "args": {"value": path("/unnamed"), "min": 1}}),
            invalid("Minimum value is 1."),
        ),
        (
            json!({"@call": "numeric", "args": {"value": path("/hex"), "min": 16, "max": 16}}),
            valid.clone(),
        ),
        (
            json!({"@call": "numeric", "args": {"value": path("/vessel"), "min": 1}}),
            invalid("Value must be a valid number."),
        ),
        (
            json!({"@call": "regex", "args": {"value": path("/vessel"), "pattern": "^MP-"}}),
            invalid("Value does not match required pattern."),
        ),
        (
            json!({"@call": "regex", "args": {"value": path("/log"), "pattern": "^"}}),
            invalid("Value exceeds the maximum length for pattern matching."),
        ),
        (
            json!({"@call": "email", "args": {"value": path("/harbour")}}),
            valid.clone(),
        ),
        (
            json!({"@call": "email", "args": {"value": path("/short")}}),
            not_an_address.clone(),
        ),
        (
            json!({"@call": "email", "args": {"value": path("/spaced")}}),
            not_an_address,
        ),
    ];
    let model = json!({
        "vessel": "Kittiwake",
        "unnamed": "",
        "depth": 7,
        "hex": " 0x10 ",
        "log": "a".repeat(4_097),
        "harbour": "berths@harbour.example.org",
        "short": "berths@harbour.x",
        "spaced": "berths@harbour example.org",
    });
    for (check, shown) in checks {
        let text = json!({"id": "root", "component": "Text", "text": check});
        let stored = stored_with("ark-7d3", vec![text], model.clone());
        assert_eq!(drawn_rows(&stored, 200), Ok(vec![shown]), "{check}");
    }
}

/// An image whose URL is too wide for the window shows the URL cut short,
/// and the cut URL is still a link to the whole of it.
#[test]
fn an_image_whose_url_is_wider_than_the_window_links_from_it_cut_short() {
    let url = "https://charts.example.org/depths/north-berth/low-water-springs.png";
    let drawn = |description: Option<&str>| {
        let mut image = json!({"id": "root", "component": "Image", "url": url});
        if let Some(description) = description {
            image["description"] = json!(description);
        }
        let drawn = read(&stored("ark-7d3", vec![image]), "ark-7d3")
            .and_then(|surface| surface.drawn(30, Takes::NoAnswer))
            .expect("it is drawn");
        let rows: Vec<String> = drawn
            .rows
            .iter()
            .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
            .collect();
        (rows, drawn.links)
    };
    let linked = |row| vec![(row, 1, url.to_string())];

    assert_eq!(
        drawn(Some("North berth")),
        (
            vec![
                "▣ North berth".to_string(),
                "  https://charts.example.org/…".to_string()
            ],
            linked(1)
        )
    );
    assert_eq!(
        drawn(Some("Depth chart of the north berth at low water springs")),
        (
            vec![
                "▣ Depth chart of the north".to_string(),
                "  berth at low water springs".to_string(),
                "  https://charts.example.org/…".to_string()
            ],
            linked(2)
        )
    );
    assert_eq!(
        drawn(None),
        (
            vec!["▣ https://charts.example.org/…".to_string()],
            linked(0)
        )
    );
}

/// A component holds only the properties the basic catalog gives it, each of
/// the type the catalog gives it, whether or not the window draws it.
#[test]
fn a_component_holding_a_property_the_catalog_does_not_give_it_is_malformed() {
    let read_one = |component: Value| read(&stored("ark-7d3", vec![component]), "ark-7d3").err();
    let text = |extra: Value| {
        let mut text = json!({"id": "root", "component": "Text", "text": "Silted"});
        for (key, value) in extra.as_object().expect("an object") {
            text[key] = value.clone();
        }
        text
    };
    for allowed in [
        json!({"weight": 1}),
        json!({"@accessibility": {"label": "Survey", "description": {"@path": "/said"}, "live": "polite", "hidden": {"@path": "/hidden"}}}),
        json!({"@metadata": {"extensions": {"tide": 1}}}),
        json!({"text": {"@call": "formatString", "args": {"value": "Silted"}, "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json"}}),
    ] {
        assert_eq!(read_one(text(allowed.clone())), None, "{allowed}");
    }
    for refused in [
        json!({"tide": "low"}),
        json!({"weight": "heavy"}),
        json!({"@accessibility": {"live": "loud"}}),
        json!({"@accessibility": {"tide": "low"}}),
        json!({"@metadata": {"tide": 1}}),
        json!({"text": {"@path": "/said", "tide": 1}}),
        json!({"text": {"@call": "formatString", "args": {"value": "Silted"}, "tide": 1}}),
        json!({"text": {"@call": "formatString", "args": {"value": "Silted"}, "catalogId": 1}}),
    ] {
        assert_eq!(
            read_one(text(refused.clone())),
            Some(Refusal::Malformed),
            "{refused}"
        );
    }

    let input = json!({
        "id": "root", "component": "DateTimeInput", "value": "2026-03-01",
        "enableDate": true, "enableTime": false, "min": "2026-01-01", "max": {"@path": "/latest"},
        "@checks": [{"condition": {"@call": "required", "args": {"value": {"@path": "/when"}}}, "message": "Say when"}],
    });
    assert_eq!(read_one(input.clone()), None);
    for (key, value) in [
        ("enableDate", json!("yes")),
        ("min", json!(1)),
        ("@checks", json!([{"condition": true}])),
        (
            "@checks",
            json!([{"condition": {"@path": "/when"}, "tide": 1}]),
        ),
        ("@checks", json!({"condition": {"@path": "/when"}})),
    ] {
        let mut input = input.clone();
        input[key] = value.clone();
        assert_eq!(read_one(input), Some(Refusal::Malformed), "{key}: {value}");
    }

    let picker = |option: Value| json!({"id": "root", "component": "ChoicePicker", "options": [option], "value": [], "filterable": true, "placeholder": "x"});
    assert_eq!(
        read_one(picker(json!({"label": "North", "value": "north"}))),
        Some(Refusal::Malformed),
        "a ChoicePicker has no placeholder"
    );
    let picker_with_option = |option: Value| {
        let mut picker = picker(option);
        picker
            .as_object_mut()
            .expect("an object")
            .remove("placeholder");
        read_one(picker)
    };
    assert_eq!(
        picker_with_option(json!({"label": "North", "value": "north"})),
        None
    );
    assert_eq!(
        picker_with_option(json!({"label": "North", "value": "north", "tide": 1})),
        Some(Refusal::Malformed)
    );

    let template = |template: Value| {
        read(
            &stored(
                "ark-7d3",
                vec![
                    json!({"id": "root", "component": "List", "children": template}),
                    json!({"id": "berth", "component": "Divider"}),
                ],
            ),
            "ark-7d3",
        )
        .err()
    };
    assert_eq!(
        template(json!({"componentId": "berth", "path": "/berths"})),
        None
    );
    assert_eq!(
        template(json!({"componentId": "berth", "path": "/berths", "tide": 1})),
        Some(Refusal::Malformed)
    );
}

/// A call can name its own catalog. One that names a catalog other than the
/// basic catalog is not the basic catalog's function, so the surface falls
/// back for that catalog.
#[test]
fn a_call_naming_another_catalog_falls_back_for_that_catalog() {
    let components = vec![json!({
        "id": "root",
        "component": "Text",
        "text": {"@call": "formatNumber", "args": {"value": 3}, "catalogId": "https://charts.example.org/catalog.json"},
    })];
    assert_eq!(
        read(&stored("ark-7d3", components), "ark-7d3").err(),
        Some(Refusal::Catalog(
            "https://charts.example.org/catalog.json".to_string()
        ))
    );
}

/// A component's metadata is opaque to the window: what its extensions hold
/// is neither called nor read for a catalog.
#[test]
fn what_a_components_metadata_holds_is_not_read_for_calls() {
    let components = vec![json!({
        "id": "root",
        "component": "Text",
        "text": "Silted",
        "@metadata": {"extensions": {"tide": {"@call": "tideAt", "catalogId": "https://charts.example.org/catalog.json"}}},
    })];
    assert_eq!(read(&stored("ark-7d3", components), "ark-7d3").err(), None);
}

/// An event's context names its values with keys of the agent's choosing,
/// so a context with keys a call would have is not read as a call. Its
/// values are, and a value calling another catalog falls back for it.
#[test]
fn an_events_context_is_read_for_its_values_not_its_keys() {
    let button = |context: Value| {
        let components = vec![
            json!({"id": "root", "component": "Button", "child": "label",
                   "action": {"event": {"name": "dredge", "context": context}}}),
            json!({"id": "label", "component": "Text", "text": "Dredge"}),
        ];
        read(&stored("ark-7d3", components), "ark-7d3").err()
    };
    assert_eq!(
        button(json!({"@call": "tideAt", "catalogId": "https://charts.example.org/catalog.json"})),
        None
    );
    assert_eq!(
        button(
            json!({"depth": {"@call": "tideAt", "args": {}, "catalogId": "https://charts.example.org/catalog.json"}})
        ),
        Some(Refusal::Catalog(
            "https://charts.example.org/catalog.json".to_string()
        ))
    );
    assert_eq!(
        button(json!({"depth": {"@call": "tideAt", "args": {}}})),
        Some(Refusal::AgentFunction("tideAt".to_string()))
    );
}

/// An event's context may carry a literal object. What it holds is data,
/// however it is written deeper down, so long as none of its own keys is
/// written as a binding's or a call's would be.
#[test]
fn an_events_context_carries_literal_objects() {
    let button = |context: Value| {
        let components = vec![
            json!({"id": "root", "component": "Button", "child": "label",
                   "action": {"event": {"name": "award", "context": context}}}),
            json!({"id": "label", "component": "Text", "text": "Award"}),
        ];
        read(&stored("ark-7d3", components), "ark-7d3").err()
    };
    assert_eq!(button(json!({"selection": {"id": "gullrock"}})), None);
    assert_eq!(
        button(json!({"selection": {"@@id": "gullrock", "tender": {"@call": "tideAt"}}})),
        None
    );
    assert_eq!(
        button(json!({"selection": {"@id": "gullrock"}})),
        Some(Refusal::Malformed)
    );
}

/// A value passed to a function or carried in an event's context is never a
/// literal null, which no dynamic value is, though a literal array or object
/// may hold one.
#[test]
fn a_literal_null_passed_as_a_value_is_malformed() {
    let button = |context: Value| {
        let components = vec![
            json!({"id": "root", "component": "Button", "child": "label",
                   "action": {"event": {"name": "dredge", "context": context}}}),
            json!({"id": "label", "component": "Text", "text": "Dredge"}),
        ];
        read(&stored("ark-7d3", components), "ark-7d3").err()
    };
    let text = |call: Value| {
        let components = vec![json!({"id": "root", "component": "Text", "text": call})];
        read(&stored("ark-7d3", components), "ark-7d3").err()
    };
    assert_eq!(button(json!({"depth": null})), Some(Refusal::Malformed));
    assert_eq!(
        text(json!({"@call": "formatString", "args": {"value": null}})),
        Some(Refusal::Malformed)
    );
    assert_eq!(button(json!({"depths": [null, 4]})), None);
    assert_eq!(button(json!({"selection": {"depth": null}})), None);
    assert_eq!(
        text(json!({"@call": "formatString", "args": {"value": "${/depth}"}})),
        None
    );
}

/// A call to one of the basic catalog's functions gives the arguments the
/// catalog defines for it, or the surface is malformed.
#[test]
fn a_call_missing_or_mistyping_its_arguments_is_malformed() {
    let text = |call: Value| {
        let components = vec![json!({"id": "root", "component": "Text", "text": call})];
        read(&stored("ark-7d3", components), "ark-7d3").err()
    };
    let depth = json!({"@path": "/depth"});
    for call in [
        json!({"@call": "formatNumber", "args": {"value": depth}}),
        json!({"@call": "formatNumber", "args": {"value": 4.5, "decimals": 1, "grouping": false}}),
        json!({"@call": "length", "args": {"value": "Kittiwake", "min": 3}}),
        json!({"@call": "and", "args": {"values": [true, depth]}}),
        json!({"@call": "@index"}),
    ] {
        assert_eq!(text(call.clone()), None, "{call}");
    }
    for call in [
        json!({"@call": "formatNumber"}),
        json!({"@call": "formatNumber", "args": {}}),
        json!({"@call": "formatNumber", "args": {"value": "4.5"}}),
        json!({"@call": "formatNumber", "args": {"value": depth, "places": 1}}),
        json!({"@call": "formatCurrency", "args": {"value": depth}}),
        json!({"@call": "regex", "args": {"value": "MP-0042", "pattern": depth}}),
        json!({"@call": "length", "args": {"value": "Kittiwake"}}),
        json!({"@call": "length", "args": {"value": "Kittiwake", "min": 1.5}}),
        json!({"@call": "length", "args": {"value": "Kittiwake", "max": -1}}),
        json!({"@call": "numeric", "args": {"value": depth, "min": "5"}}),
        json!({"@call": "and", "args": {"values": [true]}}),
        json!({"@call": "or", "args": {"values": [true, "yes"]}}),
        json!({"@call": "not", "args": {"value": 1}}),
        json!({"@call": "pluralize", "args": {"value": 2, "one": "berth"}}),
    ] {
        assert_eq!(text(call.clone()), Some(Refusal::Malformed), "{call}");
    }
}

/// A call nested in calls as deep as JSON is read is checked once for each
/// call, so a chain of them reads at once.
#[test]
fn a_chain_of_calls_each_given_the_next_reads_at_once() {
    let mut chain = json!({"@path": "/moored"});
    for _ in 0..50 {
        chain = json!({"@call": "not", "args": {"value": chain}});
    }
    let components =
        vec![json!({"id": "root", "component": "CheckBox", "label": "Moored", "value": chain})];
    let rows = drawn_rows(
        &stored_with("ark-7d3", components, json!({"moored": true})),
        60,
    )
    .expect("it is drawn");
    assert_eq!(rows, ["☑ Moored"]);
}

/// A call inside a `formatString` template gives the arguments the catalog
/// defines for it, as one written as JSON does, wherever the template is
/// read from.
#[test]
fn a_template_calling_a_function_without_its_arguments_is_malformed() {
    let format = |template: Value| json!({"@call": "formatString", "args": {"value": template}});
    let text = |template: Value, model: Value| {
        let components = vec![json!({"id": "root", "component": "Text", "text": format(template)})];
        drawn_rows(&stored_with("ark-7d3", components, model), 60)
    };
    let model = json!({"depth": 4.5, "said": "Depth ${formatNumber()}"});
    assert_eq!(
        text(
            json!("Depth ${formatNumber(value: ${/depth}, decimals: 1)}"),
            model.clone()
        ),
        Ok(vec!["Depth 4.5".to_string()])
    );
    assert_eq!(
        text(json!("Depth ${formatNumber()}"), model.clone()),
        Err(Refusal::Malformed)
    );
    assert_eq!(
        text(
            json!("Depth ${formatNumber(value: ${/depth}, places: 1)}"),
            model.clone()
        ),
        Err(Refusal::Malformed)
    );
    assert_eq!(
        text(json!({"@path": "/said"}), model),
        Err(Refusal::Malformed)
    );
}

/// A CheckBox bound to a check's result shows whether the check holds, as
/// the catalog reads a truth.
#[test]
fn a_checkbox_bound_to_a_checks_result_shows_whether_it_holds() {
    let components = vec![
        json!({"id": "root", "component": "Column", "children": ["held", "failed"]}),
        json!({"id": "held", "component": "CheckBox", "label": "Held", "value": {"@path": "/held"}}),
        json!({"id": "failed", "component": "CheckBox", "label": "Failed", "value": {"@path": "/failed"}}),
    ];
    let model =
        json!({"held": {"valid": true}, "failed": {"valid": false, "message": "Too shallow"}});
    let rows = drawn_rows(&stored_with("ark-7d3", components, model), 60).expect("it is drawn");
    let rows: Vec<&str> = rows
        .iter()
        .map(String::as_str)
        .filter(|row| !row.is_empty())
        .collect();
    assert_eq!(rows, ["☑ Held", "☐ Failed"]);
}

/// Each item of a list looks up a long path. Each lookup pays for the path
/// it follows, found or not, so the drawing runs out rather than following
/// it once for every item.
#[test]
fn a_list_that_looks_up_a_long_path_for_every_item_is_too_large() {
    let path = format!("/{}", "x".repeat(10_000));
    let components = vec![
        json!({"id": "root", "component": "List", "children": {"componentId": "berth", "path": "/berths"}}),
        json!({"id": "berth", "component": "Text", "text": {"@path": path}}),
    ];
    let stored = stored_with("ark-7d3", components, json!({"berths": vec![0; 4_000]}));
    let surface = read(&stored, "ark-7d3").expect("it reads");
    assert_eq!(
        surface.drawn(60, Takes::NoAnswer).err(),
        Some(Refusal::TooLarge)
    );
}

/// Each item of a list matches a pattern against a value. Each match pays
/// for the most the pattern may compile to times every byte of the value,
/// so the drawing runs out rather than matching it for every item.
#[test]
fn a_list_that_matches_a_pattern_for_every_item_is_too_large() {
    let matched =
        json!({"@call": "regex", "args": {"value": {"@path": "/log"}, "pattern": "silt"}});
    let components = vec![
        json!({"id": "root", "component": "List", "children": {"componentId": "berth", "path": "/berths"}}),
        json!({"id": "berth", "component": "CheckBox", "label": "Silted", "value": matched}),
    ];
    let model = json!({"log": "x".repeat(100), "berths": vec![0; 100]});
    let stored = stored_with("ark-7d3", components, model);
    assert_eq!(drawn_rows(&stored, 60).err(), Some(Refusal::TooLarge));
}

/// Each row drawn pays for the bytes it holds, so a list that draws a Card
/// round every item pays for each Card's borders across the window.
#[test]
fn a_list_of_cards_whose_borders_cost_more_than_the_budget_is_too_large() {
    let components = vec![
        json!({"id": "root", "component": "List", "children": {"componentId": "berth", "path": "/berths"}}),
        json!({"id": "berth", "component": "Card", "child": "name"}),
        json!({"id": "name", "component": "Text", "text": "N"}),
    ];
    let stored = stored_with("ark-7d3", components, json!({"berths": vec![0; 3_000]}));
    let surface = read(&stored, "ark-7d3").expect("it reads");
    assert_eq!(
        surface.drawn(1_000, Takes::NoAnswer).err(),
        Some(Refusal::TooLarge)
    );
}

/// An Icon can be drawn from an SVG path, which the terminal does not draw,
/// so it stands in as the glyph for an icon the catalog does not name. Its
/// name is a name, a binding or an SVG path, and never a call.
#[test]
fn an_icon_drawn_from_an_svg_path_stands_in_as_one_glyph() {
    let icon = |name: Value| {
        stored(
            "ark-7d3",
            vec![json!({"id": "root", "component": "Icon", "name": name})],
        )
    };
    assert_eq!(
        drawn_rows(&icon(json!({"svgPath": "M0 0 L10 10"})), 60),
        Ok(vec!["◇".to_string()])
    );
    for refused in [
        json!({"svgPath": 1}),
        json!({"svgPath": "M0 0", "tide": 1}),
        json!({"@call": "formatString", "args": {"value": "anchor"}}),
    ] {
        assert_eq!(
            drawn_rows(&icon(refused.clone()), 60).err(),
            Some(Refusal::Malformed),
            "{refused}"
        );
    }
}

/// The basic catalog lists every name an Icon may be written with, so a
/// name it does not list is malformed. A binding can still bring one, which
/// the terminal draws as it draws an SVG path.
#[test]
fn an_icon_is_written_with_a_name_the_catalog_lists() {
    let icon = |name: Value| {
        stored_with(
            "ark-7d3",
            vec![json!({"id": "root", "component": "Icon", "name": name})],
            json!({"mark": "anchor"}),
        )
    };
    assert_eq!(
        drawn_rows(&icon(json!("home")), 60),
        Ok(vec!["⌂".to_string()])
    );
    assert_eq!(
        drawn_rows(&icon(json!("anchor")), 60).err(),
        Some(Refusal::Malformed)
    );
    assert_eq!(
        drawn_rows(&icon(json!({"@path": "/mark"})), 60),
        Ok(vec!["◇".to_string()])
    );
}

/// A2UI's renderer takes an empty id for a missing one and refuses the
/// surface, so both viewers refuse it as malformed.
#[test]
fn a_component_with_an_empty_id_is_malformed() {
    let surface = stored(
        "ark-7d3",
        vec![
            json!({"id": "root", "component": "Column", "children": [""]}),
            json!({"id": "", "component": "Text", "text": "Lit"}),
        ],
    );
    assert_eq!(read(&surface, "ark-7d3").err(), Some(Refusal::Malformed));
    assert_eq!(on_the_page(&surface, "ark-7d3"), Err(Refusal::Malformed));
}

/// `stored`, its surface naming no default catalog.
fn with_no_default_catalog(stored: &str) -> String {
    let mut message: Value = serde_json::from_str(stored).expect("it is JSON");
    message["createSurface"]
        .as_object_mut()
        .expect("a createSurface")
        .remove("catalogId");
    message.to_string()
}

/// A surface may leave out its default catalog where each component and
/// each call it holds names the basic catalog itself. A call inside a
/// template takes the catalog of the `formatString` holding it, and
/// `@index` is no catalog's.
#[test]
fn a_surface_whose_components_and_calls_name_their_catalog_needs_no_default() {
    let basic = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";
    let said = json!({"@call": "formatString", "catalogId": basic, "args": {
        "value": "${@index(offset: 1)}. ${formatNumber(value: 1200)}"
    }});
    let stored = with_no_default_catalog(&stored_with(
        "ark-7d3",
        vec![
            json!({"id": "root", "component": "List", "@catalogId": basic,
                   "children": {"componentId": "said", "path": "/items"}}),
            json!({"id": "said", "component": "Text", "@catalogId": basic, "text": said}),
        ],
        json!({"items": [0]}),
    ));
    assert_eq!(drawn_rows(&stored, 60), Ok(vec!["1. 1,200".to_string()]));
}

/// Where a surface names no default catalog, a component or a call that
/// names none of its own resolves to no catalog, so the surface is not
/// drawn.
#[test]
fn a_component_or_call_with_no_catalog_to_resolve_to_is_malformed() {
    let basic = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";
    for root in [
        json!({"id": "root", "component": "Text", "text": "Silted"}),
        json!({"id": "root", "component": "Text", "@catalogId": basic,
               "text": {"@call": "formatNumber", "args": {"value": 3}}}),
    ] {
        let stored = with_no_default_catalog(&stored("ark-7d3", vec![root.clone()]));
        assert_eq!(drawn_rows(&stored, 60), Err(Refusal::Malformed), "{root}");
    }
}

/// A negative zero written in a template keeps its sign, as JavaScript
/// reads the literal, so formatting it writes `-0` as Intl does.
#[test]
fn a_negative_zero_in_a_template_keeps_its_sign() {
    for written in ["-0", "-0.0", "-0e3"] {
        let template = format!("${{formatNumber(value: {written})}}");
        let components = vec![json!({"id": "root", "component": "Text",
            "text": {"@call": "formatString", "args": {"value": template}}})];
        assert_eq!(
            drawn_rows(&stored_with("ark-7d3", components, json!({})), 60),
            Ok(vec!["-0".to_string()]),
            "{written}"
        );
    }
}

/// An extension's name is an identifier, as A2UI's reference renderer
/// checks it, in a surface's metadata and in a component's.
#[test]
fn metadata_naming_an_extension_other_than_by_an_identifier_is_malformed() {
    let on_the_surface = |name: &str| {
        let mut message: Value = serde_json::from_str(&stored(
            "ark-7d3",
            vec![json!({"id": "root", "component": "Divider"})],
        ))
        .expect("it is JSON");
        message["createSurface"]["metadata"] = json!({"extensions": {name: 1}});
        read(&message.to_string(), "ark-7d3").err()
    };
    let on_a_component = |name: &str| {
        let component = json!({"id": "root", "component": "Divider",
            "@metadata": {"extensions": {name: 1}}});
        read(&stored("ark-7d3", vec![component]), "ark-7d3").err()
    };
    for name in ["tide", "_ebb", "a2ui_tide", "tide_2", "Ebbé"] {
        assert_eq!(on_the_surface(name), None, "{name}");
        assert_eq!(on_a_component(name), None, "{name}");
    }
    for name in [
        "",
        "not-an-identifier",
        "2tide",
        "tide ebb",
        "tide.ebb",
        "tide\u{a0}ebb",
    ] {
        assert_eq!(on_the_surface(name), Some(Refusal::Malformed), "{name:?}");
        assert_eq!(on_a_component(name), Some(Refusal::Malformed), "{name:?}");
    }
}

/// A drawing that spends exactly the budget has not run out, and one that
/// asks for more than is left has.
#[test]
fn a_drawing_spending_exactly_the_budget_is_not_too_large() {
    let budget = Budget::new();
    assert!(budget.spend(MOST_WORK));
    assert_eq!(budget.refusal(), None);
    assert!(!budget.spend(1));
    assert_eq!(budget.refusal(), Some(Refusal::TooLarge));
}
