//! What carries from a bead's A2UI surface into the one a collection
//! replaces it with while the reader is filling it in, as `bdi web` carries
//! it: each value the reader gave, wherever a component the new surface's
//! root reaches binds the same place, and the Button or input the ring was
//! on, wherever the new surface draws the same control of the same
//! component.

use super::bound::Scope;
use super::drawn::ROOT;
use super::entered::set;
use super::picture::Pictures;
use super::{
    bound_by, read, Budget, Component, Moment, Pressable, Surface, Takes, TextVariant, Touched,
};

/// The width a surface is drawn at to learn what a press reaches in it,
/// which is the same at any width.
const REACHED_AT: usize = 80;

/// What the reader did to a surface, `touched`, carried into `stored`, the
/// surface that replaced it for the bead `bead`. Each value they gave goes
/// in where a component the new surface's root reaches binds the same
/// place, a List's rows each under their own item, and nothing they opened
/// does, as A2UI's renderer draws a surface written afresh. Where the new
/// surface has no place for one, or cannot be drawn, what is carried says
/// it was dropped.
pub(crate) fn carried(touched: &Touched, stored: &str, bead: &str) -> Touched {
    let nothing_carried = Touched {
        dropped: touched.dropped || !touched.given.is_empty(),
        ..Touched::default()
    };
    let (Some(given_in), Ok(mut surface), Ok(bound)) =
        (&touched.model, read(stored, bead), bound_by(stored, bead))
    else {
        return nothing_carried;
    };
    let mut carried = Touched {
        dropped: touched.dropped,
        ..Touched::default()
    };
    for at in &touched.given {
        let written = given_in
            .pointer(at)
            .filter(|_| bound.contains(at))
            .and_then(|value| set(&surface.model, at, value.clone()).ok());
        match written {
            Some(written) => {
                surface.model = written;
                carried.given.insert(at.clone());
            }
            None => carried.dropped = true,
        }
    }
    if carried.given.is_empty() {
        return carried;
    }
    if surface
        .drawn_with(REACHED_AT, Pictures::NONE, Takes::NoAnswer)
        .is_err()
    {
        return nothing_carried;
    }
    carried.model = Some(surface.model);
    carried
}

/// A Button or input the way the reader knows it, wherever a surface draws
/// it: its component, the item of each list it is drawn for, the kind of
/// control it is, and the option or tab it chooses.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Held {
    id: String,
    /// The JSON Pointer its relative paths start from.
    base: String,
    control: Control,
    choosing: Option<Choosing>,
}

/// The kind of control a press reaches. A component drawn again as another
/// kind is another control, so a press there would do what the reader did
/// not mean.
#[derive(Debug, Clone, PartialEq)]
enum Control {
    Button,
    Field(TextVariant),
    CheckBox,
    Choices { several: bool },
    Moment(Moment),
    Slider,
    Tab,
    Trigger,
}

/// What a control chooses among its component's: an option of a
/// ChoicePicker, by its value wherever it sits, or a tab, by its place.
#[derive(Debug, Clone, PartialEq)]
enum Choosing {
    Option(String),
    Tab(usize),
}

impl Surface {
    /// `pressable` as the reader knows it, where the surface draws it.
    pub(crate) fn held(&self, pressable: &Pressable) -> Option<Held> {
        let budget = Budget::new();
        let root = Scope::root(&self.model, &budget);
        let scope = self.scope_of(ROOT, root, &pressable.id, &pressable.at)?;
        let component = self.components.get(&pressable.id)?;
        let control = match component {
            Component::Button { .. } => Control::Button,
            Component::TextField { variant, .. } => Control::Field(*variant),
            Component::CheckBox { .. } => Control::CheckBox,
            Component::ChoicePicker { several, .. } => Control::Choices { several: *several },
            Component::DateTimeInput { moment, .. } => Control::Moment(*moment),
            Component::Slider { .. } => Control::Slider,
            Component::Tabs(_) => Control::Tab,
            Component::Modal { .. } => Control::Trigger,
            _ => return None,
        };
        let choosing = match (component, pressable.choice) {
            (Component::ChoicePicker { options, .. }, Some(choice)) => {
                Some(Choosing::Option(options.get(choice)?.value.clone()))
            }
            (Component::Tabs(_), Some(tab)) => Some(Choosing::Tab(tab)),
            _ => None,
        };
        Some(Held {
            id: pressable.id.clone(),
            base: scope.base,
            control,
            choosing,
        })
    }

    /// The inputs a press reaches on this surface that write their value at
    /// `at`, a JSON Pointer, in the order the surface draws them, on a bead
    /// that takes an answer from a press where `answerable`.
    pub(crate) fn inputs_writing(&self, at: &str, answerable: bool) -> Vec<Pressable> {
        let takes = if answerable {
            Takes::Answers
        } else {
            Takes::NoAnswer
        };
        let Ok(drawn) = self.drawn_with(REACHED_AT, Pictures::NONE, takes) else {
            return Vec::new();
        };
        drawn
            .pressable
            .into_iter()
            .map(|drawn| drawn.pressable)
            .filter(|pressable| pressable.choice.is_none())
            .filter(|pressable| self.writes_at(pressable).as_deref() == Some(at))
            .collect()
    }

    /// The Button or input a press reaches on this surface that is `held`,
    /// on a bead that `takes` an answer from a press or not.
    pub(crate) fn holding(&self, held: &Held, takes: Takes) -> Option<Pressable> {
        let drawn = self.drawn_with(REACHED_AT, Pictures::NONE, takes).ok()?;
        drawn
            .pressable
            .into_iter()
            .map(|drawn| drawn.pressable)
            .filter(|pressable| pressable.id == held.id)
            .find(|pressable| self.held(pressable).as_ref() == Some(held))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::{json, Value};

    use super::*;

    const BEAD: &str = "ark-7d6";

    /// The data model `model` with `value` at `at`.
    fn with(model: Value, at: &str, value: Value) -> Value {
        set(&model, at, value).expect("the model has room")
    }

    /// A surface for `BEAD` of `components`, with `model` as its data model.
    fn stored(components: Value, model: Value) -> String {
        json!({"version": "1.0", "createSurface": {
            "surfaceId": BEAD,
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": components,
            "dataModel": model
        }})
        .to_string()
    }

    /// What a reader did who gave `values`, each at its pointer, in a
    /// surface whose own data model was `model`.
    fn given(model: Value, values: &[(&str, Value)]) -> Touched {
        let model = values
            .iter()
            .fold(model, |model, (at, value)| with(model, at, value.clone()));
        Touched {
            model: Some(model),
            given: values.iter().map(|(at, _)| at.to_string()).collect(),
            ..Touched::default()
        }
    }

    fn pointers(pointers: &[&str]) -> BTreeSet<String> {
        pointers.iter().map(|at| at.to_string()).collect()
    }

    /// A value carries where a component the new surface's root reaches
    /// binds the same place, even in a Text's call, and is dropped where
    /// none does.
    #[test]
    fn a_value_carries_where_the_new_surface_binds_its_place() {
        let touched = given(
            json!({"wicks": 3, "note": ""}),
            &[("/wicks", json!(5)), ("/note", json!("Trim them"))],
        );
        let trimming = stored(
            json!([
                {"id": "root", "component": "Column", "children": ["note", "counted"]},
                {"id": "note", "component": "TextField", "label": "Remark", "value": {"@path": "note"}},
                {"id": "counted", "component": "Text",
                 "text": {"@call": "formatNumber", "args": {"value": {"@path": "/tally"}}}}
            ]),
            json!({"note": ""}),
        );

        let carried = carried(&touched, &trimming, BEAD);

        assert_eq!(carried.model, Some(json!({"note": "Trim them"})));
        assert_eq!(carried.given, pointers(&["/note"]));
        assert!(carried.dropped);
    }

    /// A value typed in a List's row carries into a row the new surface
    /// draws, and is dropped where its root no longer reaches the List, even
    /// beside a component it does not reach that binds the same place.
    #[test]
    fn a_value_in_a_row_carries_only_into_a_row_the_new_surface_draws() {
        let rows = json!({"wicks": [{"length": ""}, {"length": ""}]});
        let touched = given(rows.clone(), &[("/wicks/1/length", json!("Long"))]);
        let measuring = |reached: Value| {
            stored(
                json!([
                    {"id": "root", "component": "Column", "children": reached},
                    {"id": "said", "component": "Text", "text": "Measure"},
                    {"id": "wicks", "component": "List",
                     "children": {"componentId": "wick", "path": "/wicks"}},
                    {"id": "wick", "component": "TextField", "label": "Length",
                     "value": {"@path": "length"}},
                    {"id": "stray", "component": "TextField", "label": "Stray",
                     "value": {"@path": "/wicks/1/length"}}
                ]),
                rows.clone(),
            )
        };

        let drawn = carried(&touched, &measuring(json!(["said", "wicks"])), BEAD);
        let unreached = carried(&touched, &measuring(json!(["said"])), BEAD);

        assert_eq!(
            drawn.model,
            Some(json!({"wicks": [{"length": ""}, {"length": "Long"}]}))
        );
        assert!(!drawn.dropped);
        assert_eq!(unreached.model, None);
        assert!(unreached.dropped);
    }

    /// A binding is an `@path`, so a value given under a place a surface
    /// names only as a `path` in a Button's context is dropped, and one
    /// given under a place spelt another way carries.
    #[test]
    fn a_binding_is_an_at_path_however_it_is_spelt() {
        let touched = given(json!({}), &[("/old", json!("Long"))]);
        let wick = |value: Value| {
            stored(
                json!([
                    {"id": "root", "component": "Column", "children": ["wick", "send"]},
                    {"id": "wick", "component": "TextField", "label": "Length", "value": value},
                    {"id": "send", "component": "Button", "child": "send_label",
                     "action": {"event": {"name": "sent", "context": {"was": {"path": "/old"}}}}},
                    {"id": "send_label", "component": "Text", "text": "Send"}
                ]),
                json!({}),
            )
        };

        let elsewhere = carried(&touched, &wick(json!({"@path": "/new"})), BEAD);
        let spelt = carried(&touched, &wick(json!({"@path": "/old/"})), BEAD);

        assert!(elsewhere.dropped);
        assert_eq!(spelt.model, Some(json!({"old": "Long"})));
        assert!(!spelt.dropped);
    }

    /// A surface the window cannot draw takes nothing the reader gave, and
    /// says so, and a change that drops nothing keeps saying what an earlier
    /// one dropped.
    #[test]
    fn what_was_dropped_stays_said_until_the_reader_gives_again() {
        let touched = given(json!({}), &[("/note", json!("Trim"))]);
        let refused = carried(&touched, "not a surface", BEAD);
        assert!(refused.dropped);
        assert!(refused.given.is_empty());

        let after = Touched {
            dropped: true,
            ..Touched::default()
        };
        let plain = stored(
            json!([{"id": "root", "component": "Text", "text": "Done"}]),
            json!({}),
        );
        assert!(carried(&after, &plain, BEAD).dropped);
    }

    /// A surface that reads but that the window refuses as it draws it,
    /// here for a template its data model holds that does not read, takes
    /// nothing the reader gave, though it binds the place they gave it at.
    #[test]
    fn a_surface_the_window_refuses_as_it_draws_takes_nothing() {
        let touched = given(json!({}), &[("/note", json!("Trim"))]);
        let refusing = stored(
            json!([
                {"id": "root", "component": "Column", "children": ["note", "said"]},
                {"id": "note", "component": "TextField", "label": "Note", "value": {"@path": "/note"}},
                {"id": "said", "component": "Text",
                 "text": {"@call": "formatString", "args": {"value": {"@path": "/said"}}}}
            ]),
            json!({"note": "", "said": "${/cut off}"}),
        );

        let carried = carried(&touched, &refusing, BEAD);

        assert_eq!(carried.model, None);
        assert!(carried.given.is_empty());
        assert!(carried.dropped);
    }

    /// An option of a ChoicePicker is held by its value, wherever the new
    /// surface puts it, and a component drawn as another kind of control is
    /// not held.
    #[test]
    fn an_option_is_held_by_its_value_and_a_control_by_its_kind() {
        let drawing = |oils: Value| {
            let surface = stored(
                json!([
                    {"id": "root", "component": "Column", "children": ["oils"]},
                    oils
                ]),
                json!({"oils": []}),
            );
            read(&surface, BEAD).expect("the window draws it")
        };
        let choosing = |oils: &[&str]| {
            let options: Vec<Value> = oils
                .iter()
                .map(|oil| json!({"label": oil, "value": oil}))
                .collect();
            drawing(json!({"id": "oils", "component": "ChoicePicker",
                           "variant": "multipleSelection", "label": "Oils",
                           "options": options, "value": {"@path": "/oils"}}))
        };
        let on_colza = Pressable {
            id: "oils".to_string(),
            at: vec![0],
            choice: Some(1),
        };
        let held = choosing(&["whale", "colza", "olive"])
            .held(&on_colza)
            .expect("the option is drawn");

        let moved = choosing(&["olive", "whale", "colza"]);
        let retyped = drawing(
            json!({"id": "oils", "component": "TextField", "label": "Oils",
                                     "value": {"@path": "/oils"}}),
        );

        assert_eq!(
            moved.holding(&held, Takes::Answers),
            Some(Pressable {
                choice: Some(2),
                ..on_colza
            })
        );
        assert_eq!(retyped.holding(&held, Takes::Answers), None);
    }
}
