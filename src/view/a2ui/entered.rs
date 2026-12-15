//! What a press on a surface's input does in the bead window: change the
//! surface's data model at once, for a CheckBox or an option of a
//! ChoicePicker, or ask for the text a TextField, a DateTimeInput or a
//! Slider takes.
//! Each input writes its value as A2UI's renderer writes it, so a Button
//! pressed afterwards sends what `bdi web` sends for the same edits.

use serde_json::{json, Map, Value};

use super::bound::{text_of, truth_of, Scope};
use super::drawn::ROOT;
use super::{
    Budget, Component, Moment, Opened, Pressable, Pressed, Range, Surface, TextVariant, MOST_NESTED,
};
use crate::view::phrase;

/// What a press on a Button, an input, a tab's title or a Modal does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Operated {
    /// What pressing the Button does.
    Pressed(Pressed),
    /// The surface's data model with the input changed.
    Changed(Value),
    /// The reader types the input's value: the entry asks `asks`, and starts
    /// out holding the value the input holds, drawn as dots where the field
    /// is `obscured`.
    Asks {
        asks: String,
        holding: String,
        obscured: bool,
    },
    /// What the reader has opened on the surface, with the tab chosen, or
    /// the Modal opened or closed.
    Opened(Opened),
    /// The input could not be changed, and why.
    Unchanged(NotEntered),
    /// Nothing, because the surface draws no such Button, or no input there
    /// the window can edit.
    Nothing,
}

/// Why what the reader entered did not change the data model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotEntered {
    /// Text that does not read as what a DateTimeInput takes, which is
    /// written in the form named.
    NotAMoment(&'static str),
    /// Text that does not read as a number, typed into a number field.
    NotANumber,
    /// A place A2UI's renderer cannot write the value at, which it names.
    NoPlace(String),
}

/// The deepest index of an array A2UI's renderer writes at.
const FURTHEST_INDEX: usize = 10_000;

/// The most places one write may pad arrays with to reach its index. The
/// renderer pads as far as any index it writes at, and a path through many
/// such indexes would make one write build more than any reader could
/// enter. This is `bdi`'s own limit, which lets a write reach the furthest
/// index of one array.
const MOST_PADDED: usize = FURTHEST_INDEX + 1;

/// The path segments A2UI's renderer refuses to write through.
const FORBIDDEN_SEGMENTS: [&str; 3] = ["__proto__", "constructor", "prototype"];

/// The form the reader writes a date in, and a time.
const DATE: &str = "%Y-%m-%d";
const TIME: &str = "%H:%M";

impl Surface {
    /// The surface drawn and pressed with `model` as its data model, which
    /// holds the values the reader has entered.
    pub(crate) fn with_model(self, model: Value) -> Surface {
        Surface { model, ..self }
    }

    /// What a press on `pressable` does, at the time `at`, given as an
    /// ISO 8601 timestamp, where the reader has typed `words` into the
    /// question's own field.
    pub(crate) fn operated(&self, pressable: &Pressable, at: &str, words: &str) -> Operated {
        let budget = Budget::new();
        let root = Scope::root(&self.model, &budget);
        let (Some(component), Some(scope)) = (
            self.components.get(&pressable.id),
            self.scope_of(ROOT, root, &pressable.id, &pressable.at),
        ) else {
            return Operated::Nothing;
        };
        if let Component::Button { .. } = component {
            return Operated::Pressed(self.press(pressable, at, words));
        }
        if let Some(opened) = self.opens(component, pressable) {
            return Operated::Opened(opened);
        }
        let Some(path) = editable(component, &scope) else {
            return Operated::Nothing;
        };
        let now = scope.resolve(bound_value(component));
        let changed = |value| self.written(&scope, path, value);
        match (component, pressable.choice) {
            (Component::CheckBox { .. }, None) => changed(Value::Bool(!truth_of(&now))),
            (
                Component::ChoicePicker {
                    options, several, ..
                },
                Some(choice),
            ) => {
                let Some(option) = options.get(choice) else {
                    return Operated::Nothing;
                };
                changed(chosen(&now, &option.value, *several))
            }
            (Component::TextField { label, variant, .. }, None) => Operated::Asks {
                asks: phrase::entering(&scope.text(label), None),
                holding: text_of(&now),
                obscured: *variant == TextVariant::Obscured,
            },
            (Component::DateTimeInput { label, moment, .. }, None) => Operated::Asks {
                asks: phrase::entering(
                    &label
                        .as_ref()
                        .map(|label| scope.text(label))
                        .unwrap_or_default(),
                    Some(moment.form()),
                ),
                holding: shown_moment(&text_of(&now), *moment),
                obscured: false,
            },
            (Component::Slider { label, range, .. }, None) => Operated::Asks {
                asks: phrase::entering(
                    &label
                        .as_ref()
                        .map(|label| scope.text(label))
                        .unwrap_or_default(),
                    Some(&range.form()),
                ),
                holding: text_of(&now),
                obscured: false,
            },
            _ => Operated::Nothing,
        }
    }

    /// The surface's data model with what the reader typed, `typed`, entered
    /// into the TextField or DateTimeInput `pressable`. Nothing where the
    /// surface draws no such input the window can edit.
    pub(crate) fn entered(
        &self,
        pressable: &Pressable,
        typed: &str,
    ) -> Option<Result<Value, NotEntered>> {
        let budget = Budget::new();
        let root = Scope::root(&self.model, &budget);
        let component = self.components.get(&pressable.id)?;
        let scope = self.scope_of(ROOT, root, &pressable.id, &pressable.at)?;
        let path = editable(component, &scope)?;
        let value = match component {
            Component::TextField {
                variant: TextVariant::Number,
                ..
            } if !typed.is_empty() && !a_number(typed) => {
                return Some(Err(NotEntered::NotANumber));
            }
            Component::TextField { .. } => Value::String(typed.to_string()),
            Component::DateTimeInput { value, moment, .. } => {
                match moment.entered(&text_of(&scope.resolve(value)), typed) {
                    Ok(value) => Value::String(value),
                    Err(refused) => return Some(Err(refused)),
                }
            }
            Component::Slider { range, .. } => match typed.parse::<f64>() {
                Ok(number) if a_number(typed) => a_javascript_number(range.slid(number)),
                _ => return Some(Err(NotEntered::NotANumber)),
            },
            _ => return None,
        };
        let pointer = scope.pointer(path);
        Some(set(&self.model, &pointer, value))
    }

    /// The JSON Pointer the input `pressable` writes its value at, where the
    /// surface draws such an input the window can edit.
    pub(crate) fn writes_at(&self, pressable: &Pressable) -> Option<String> {
        let budget = Budget::new();
        let root = Scope::root(&self.model, &budget);
        let component = self.components.get(&pressable.id)?;
        let scope = self.scope_of(ROOT, root, &pressable.id, &pressable.at)?;
        Some(scope.pointer(editable(component, &scope)?))
    }

    /// The data model with `value` written where the input bound to `path`
    /// in `scope` writes it.
    fn written(&self, scope: &Scope, path: &str, value: Value) -> Operated {
        let pointer = scope.pointer(path);
        match set(&self.model, &pointer, value) {
            Ok(model) => Operated::Changed(model),
            Err(refused) => Operated::Unchanged(refused),
        }
    }
}

/// The path the input `component` writes its value at, where the window can
/// edit it as drawn in `scope`. An input whose value is bound to no path has
/// nowhere in the data model to write to, and a TextField holding a line
/// break would lose it in the window's one-line entry.
pub(super) fn editable<'c>(component: &'c Component, scope: &Scope) -> Option<&'c str> {
    let path = bound_value(component).get("@path")?.as_str()?;
    match component {
        Component::TextField { value, .. } if scope.text(value).contains(['\n', '\r']) => None,
        Component::TextField { .. }
        | Component::CheckBox { .. }
        | Component::ChoicePicker { .. }
        | Component::DateTimeInput { .. }
        | Component::Slider { .. } => Some(path),
        _ => None,
    }
}

/// The value an input shows, as the surface writes it, or null for any
/// other component.
pub(super) fn bound_value(component: &Component) -> &Value {
    match component {
        Component::TextField { value, .. }
        | Component::CheckBox { value, .. }
        | Component::ChoicePicker { value, .. }
        | Component::DateTimeInput { value, .. }
        | Component::Slider { value, .. } => value,
        _ => &Value::Null,
    }
}

/// Whether `typed` is a floating-point number as HTML writes one, which is
/// what a browser's number field holds: a sign of `-` at most, digits with
/// a fraction after a point or without one, and an exponent.
fn a_number(typed: &str) -> bool {
    let digits = |written: &str| !written.is_empty() && written.bytes().all(|b| b.is_ascii_digit());
    let unsigned = typed.strip_prefix('-').unwrap_or(typed);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let mantissa_reads = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole.is_empty() || digits(whole)) && digits(fraction),
        None => digits(mantissa),
    };
    mantissa_reads
        && exponent
            .is_none_or(|exponent| digits(exponent.strip_prefix(['-', '+']).unwrap_or(exponent)))
}

/// What a ChoicePicker holding `now` holds once `option` is pressed: the
/// option alone, or for a choice of several, every option chosen before
/// with `option` taken out where it was among them and added where not.
fn chosen(now: &Value, option: &str, several: bool) -> Value {
    let option = json!(option);
    if !several {
        return json!([option]);
    }
    let mut chosen = match now {
        Value::Array(chosen) => chosen.clone(),
        Value::String(_) => vec![now.clone()],
        _ => Vec::new(),
    };
    match chosen.iter().position(|was| *was == option) {
        Some(_) => chosen.retain(|was| *was != option),
        None => chosen.push(option),
    }
    Value::Array(chosen)
}

/// `number` as a JSON value, written as JavaScript's `JSON.stringify` writes
/// it: a whole number without a fraction.
fn a_javascript_number(number: f64) -> Value {
    /// The largest whole number a JavaScript number holds exactly.
    const MOST_EXACT: f64 = 9_007_199_254_740_991.0;
    if number.fract() == 0.0 && number.abs() <= MOST_EXACT {
        // Exact: a whole number within the range an f64 holds exactly.
        #[allow(clippy::cast_possible_truncation)]
        return Value::from(number as i64);
    }
    serde_json::Number::from_f64(number).map_or(Value::Null, Value::Number)
}

impl Range {
    /// How the entry names the numbers the slider takes.
    fn form(self) -> String {
        format!(
            "{} to {}",
            text_of(&json!(self.min)),
            text_of(&json!(self.max))
        )
    }

    /// The distance between two numbers the slider takes. Without steps a
    /// browser's range moves in ones.
    fn step(self) -> f64 {
        match self.steps {
            Some(steps) if self.max > self.min => (self.max - self.min) / steps,
            _ => 1.0,
        }
    }

    /// The number the slider takes for `number`, as a browser's range input
    /// sanitizes its value: held between the min and the max, then moved to
    /// the nearest step from the min, the higher of two as near, that is no
    /// further than the max. A max below the min leaves the min alone, and
    /// so does a range too wide for a number to measure.
    pub(super) fn slid(self, number: f64) -> f64 {
        if self.max < self.min {
            return self.min;
        }
        let step = self.step();
        let held = number.clamp(self.min, self.max);
        let at = |taken: f64| self.min + taken * step;
        let mut taken = (decimal((held - self.min) / step, 1.0) + 0.5).floor();
        // Past the max only where it is past it however it is written.
        if at(taken).min(decimal(at(taken), step)) > self.max {
            taken -= 1.0;
        }
        let slid = decimal(at(taken), step);
        if slid.is_finite() {
            slid.clamp(self.min, self.max)
        } else {
            self.min
        }
    }

    /// The number a browser's range input shows for the value `value` the
    /// renderer gives it: nothing given as 0, a number or the text of one as
    /// it is, and anything else as the middle of the range, each then
    /// sanitized as `slid` says.
    pub(super) fn shows(self, value: &Value) -> f64 {
        let given = match value {
            Value::Null => Some(0.0),
            Value::Number(number) => number.as_f64(),
            Value::String(text) if text.is_empty() => Some(0.0),
            Value::String(text) if a_number(text) => text.parse().ok(),
            _ => None,
        };
        let middle = if self.max < self.min {
            self.min
        } else {
            self.min + (self.max - self.min) / 2.0
        };
        self.slid(given.unwrap_or(middle))
    }

    /// How far along the range `value` shows, from 0 at the min to 1 at the
    /// max.
    pub(super) fn along(self, value: &Value) -> f64 {
        if self.max <= self.min {
            return 0.0;
        }
        (self.shows(value) - self.min) / (self.max - self.min)
    }
}

/// `number` to the fifteen significant digits a decimal step is exact to, so
/// a step of a tenth taken three times is 0.3, and 0.15 is one and a half
/// tenths, as a browser takes them. Only the error of binary arithmetic goes,
/// which is less than a millionth of `unit`: a number whose sixteenth digit
/// is part of a step keeps it.
fn decimal(number: f64, unit: f64) -> f64 {
    let rounded: f64 = format!("{number:.14e}").parse().unwrap_or(number);
    if (rounded - number).abs() < unit / 1e6 {
        rounded
    } else {
        number
    }
}

impl Moment {
    /// The form the reader writes a value in.
    fn form(self) -> &'static str {
        match (self.date, self.time) {
            (true, true) => "YYYY-MM-DD HH:MM",
            (false, true) => "HH:MM",
            _ => "YYYY-MM-DD",
        }
    }

    /// What an input holding `now` writes once the reader has typed
    /// `typed`. Each of the date and the time that the reader changed is
    /// written as the renderer writes a change to its own field, the date
    /// first: the date over the time already held, and the time over the
    /// date already held. Nothing typed into an input taking one part
    /// writes nothing, as emptying the renderer's one field does.
    fn entered(self, now: &str, typed: &str) -> Result<String, NotEntered> {
        if self.date != self.time && typed.trim().is_empty() {
            return Ok(String::new());
        }
        let refused = || NotEntered::NotAMoment(self.form());
        let mut parts = typed.split_whitespace();
        let date = self.date.then(|| parts.next()).flatten();
        let time = self.time.then(|| parts.next()).flatten();
        let read = parts.next().is_none()
            && date.is_none_or(|date| {
                chrono::NaiveDate::parse_from_str(date, DATE)
                    .is_ok_and(|read| read.format(DATE).to_string() == date)
            })
            && time.is_none_or(|time| {
                chrono::NaiveTime::parse_from_str(time, TIME)
                    .is_ok_and(|read| read.format(TIME).to_string() == time)
            })
            && date.is_some() == self.date
            && time.is_some() == self.time;
        if !read {
            return Err(refused());
        }
        let mut written = now.to_string();
        if let Some(date) = date.filter(|date| *date != part(&written, Part::Date)) {
            written = if self.time {
                let time = match written.split('T').nth(1) {
                    Some(time) if written.contains('T') => time.to_string(),
                    _ if written.contains(':') => written.clone(),
                    _ => "00:00:00".to_string(),
                };
                format!("{date}T{time}")
            } else {
                date.to_string()
            };
        }
        if let Some(time) = time.filter(|time| *time != part(&written, Part::Time)) {
            written = if self.date {
                // The date was written first, so the value holds one.
                let date = match written.split('T').next() {
                    Some(date) if written.contains('T') => date.to_string(),
                    _ => written.clone(),
                };
                format!("{date}T{time}:00")
            } else {
                time.to_string()
            };
        }
        Ok(written)
    }
}

/// A part of a DateTimeInput's value, which A2UI's renderer shows in a
/// field of its own.
#[derive(Clone, Copy)]
enum Part {
    Date,
    Time,
}

/// The `part` of `value` A2UI's renderer shows: the date before a `T` and
/// the hours and minutes after it, or, where there is no `T`, a value that
/// reads as that part on its own. Empty where it reads as neither.
fn part(value: &str, part: Part) -> &str {
    let mut halves = value.split('T');
    let (written, mark) = match (value.contains('T'), part) {
        (true, Part::Date) => (halves.next().unwrap_or_default(), None),
        (true, Part::Time) => (halves.nth(1).unwrap_or_default(), None),
        (false, Part::Date) => (value, Some('-')),
        (false, Part::Time) => (value, Some(':')),
    };
    if mark.is_some_and(|mark| !written.contains(mark)) {
        return "";
    }
    let keep = match part {
        Part::Date => 10,
        Part::Time => 5,
    };
    let end = written
        .char_indices()
        .nth(keep)
        .map_or(written.len(), |(at, _)| at);
    &written[..end]
}

/// What a DateTimeInput holding `value` shows, as A2UI's renderer fills its
/// fields: the date, then the time, each where the input takes it and the
/// value holds it.
pub(super) fn shown_moment(value: &str, moment: Moment) -> String {
    let date = moment.date.then_some(part(value, Part::Date));
    let time = moment.time.then_some(part(value, Part::Time));
    date.into_iter()
        .chain(time)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `model` with `value` written at the JSON Pointer `pointer`, as A2UI's
/// renderer writes an input's value: making an object or an array for each
/// place on the way that holds nothing, an array where the next segment is
/// an index, and refusing to write through a value that is neither. A
/// pointer deeper than `MOST_NESTED`, or one whose indexes would pad arrays
/// with more than `MOST_PADDED` places, is refused too.
pub(super) fn set(model: &Value, pointer: &str, value: Value) -> Result<Value, NotEntered> {
    let no_place = || NotEntered::NoPlace(pointer.to_string());
    let segments: Vec<String> = pointer
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| segment.replace("~1", "/").replace("~0", "~"))
        .collect();
    let forbidden = segments
        .iter()
        .any(|segment| FORBIDDEN_SEGMENTS.contains(&segment.as_str()));
    if forbidden || segments.len() > MOST_NESTED {
        return Err(no_place());
    }
    let mut padded = 0;
    let mut reach = |items: &mut Vec<Value>, index: usize| {
        let more = (index + 1).saturating_sub(items.len());
        padded += more;
        if padded > MOST_PADDED {
            return Err(no_place());
        }
        items.resize(items.len() + more, Value::Null);
        Ok(())
    };
    let Some((last, way)) = segments.split_last() else {
        return Ok(if value.is_null() { json!({}) } else { value });
    };
    let mut written = if model.is_null() {
        json!({})
    } else {
        model.clone()
    };
    let mut at = &mut written;
    for (step, segment) in way.iter().enumerate() {
        let next = segments.get(step + 1).unwrap_or(last);
        let held = match at {
            Value::Array(items) => {
                let index = an_index(segment).ok_or_else(no_place)?;
                reach(items, index)?;
                &mut items[index]
            }
            Value::Object(fields) => fields.entry(segment.clone()).or_insert(Value::Null),
            _ => return Err(no_place()),
        };
        if held.is_null() {
            *held = if !written_as_an_index(next) {
                Value::Object(Map::new())
            } else if an_index(next).is_some() {
                json!([])
            } else {
                return Err(no_place());
            };
        }
        if !(held.is_object() || held.is_array()) {
            return Err(no_place());
        }
        at = held;
    }
    match at {
        Value::Array(items) => {
            let index = an_index(last).ok_or_else(no_place)?;
            reach(items, index)?;
            items[index] = value;
        }
        Value::Object(fields) => {
            fields.insert(last.clone(), value);
        }
        _ => return Err(no_place()),
    }
    Ok(written)
}

/// The array index `segment` names, as A2UI's renderer reads one: a whole
/// number written without a leading zero, no further than `FURTHEST_INDEX`.
fn an_index(segment: &str) -> Option<usize> {
    written_as_an_index(segment)
        .then(|| segment.parse().ok())
        .flatten()
        .filter(|index| *index <= FURTHEST_INDEX)
}

/// Whether `segment` is written as an array index: a whole number with no
/// leading zero.
pub(super) fn written_as_an_index(segment: &str) -> bool {
    segment == "0"
        || (!segment.starts_with('0')
            && !segment.is_empty()
            && segment.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::{json, Value};

    use super::{set, NotEntered, Operated};
    use crate::view::a2ui::{read, Pressable, Surface};

    const AT: &str = "2027-03-02T15:00:00Z";

    /// A surface for `ark-7d3` holding `components` over the data model
    /// `model`.
    fn surface(components: Vec<Value>, model: Value) -> Surface {
        let stored = json!({"version": "1.0", "createSurface": {
            "surfaceId": "ark-7d3",
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": components,
            "dataModel": model,
        }});
        read(&stored.to_string(), "ark-7d3").expect("it is read")
    }

    fn at(id: &str, at: &[usize], choice: Option<usize>) -> Pressable {
        Pressable {
            id: id.to_string(),
            at: at.to_vec(),
            choice,
        }
    }

    /// The data model a press on `pressed` leaves.
    fn changed(surface: &Surface, pressed: &Pressable) -> Value {
        match surface.operated(pressed, AT, "") {
            Operated::Changed(model) => model,
            other => panic!("pressing {pressed:?} gave {other:?}"),
        }
    }

    /// A press on a CheckBox writes the other truth at the path it is bound
    /// to.
    #[test]
    fn a_press_on_a_checkbox_ticks_it_or_takes_the_tick_off() {
        let tow = json!({"id": "root", "component": "CheckBox", "label": "Tow the barge in", "value": {"@path": "/input/tow"}});
        let unticked = surface(vec![tow.clone()], json!({"input": {"tow": false}}));
        let ticked = surface(vec![tow.clone()], json!({"input": {"tow": true}}));
        let unwritten = surface(vec![tow], json!({}));

        assert_eq!(
            changed(&unticked, &at("root", &[], None)),
            json!({"input": {"tow": true}})
        );
        assert_eq!(
            changed(&ticked, &at("root", &[], None)),
            json!({"input": {"tow": false}})
        );
        assert_eq!(
            changed(&unwritten, &at("root", &[], None)),
            json!({"input": {"tow": true}})
        );
    }

    fn picker(variant: &str, chosen: Value) -> Surface {
        let picker = json!({"id": "root", "component": "ChoicePicker", "variant": variant,
            "options": [{"label": "North berth", "value": "north"}, {"label": "South berth", "value": "south"}],
            "value": {"@path": "/berths"}});
        surface(vec![picker], json!({"berths": chosen}))
    }

    /// A press on an option of a choice of one makes it the one chosen.
    #[test]
    fn a_press_on_an_option_of_a_choice_of_one_chooses_it_alone() {
        let one = picker("mutuallyExclusive", json!(["north"]));

        assert_eq!(
            changed(&one, &at("root", &[], Some(1))),
            json!({"berths": ["south"]})
        );
        assert_eq!(
            changed(&one, &at("root", &[], Some(0))),
            json!({"berths": ["north"]})
        );
    }

    /// A press on an option of a choice of several adds it after those
    /// chosen, or takes it out where it was chosen. A lone value counts as
    /// the one option chosen, as the renderer reads it.
    #[test]
    fn a_press_on_an_option_of_a_choice_of_several_adds_or_takes_it_out() {
        let several = picker("multipleSelection", json!(["south"]));
        let lone = picker("multipleSelection", json!("south"));

        assert_eq!(
            changed(&several, &at("root", &[], Some(0))),
            json!({"berths": ["south", "north"]})
        );
        assert_eq!(
            changed(&several, &at("root", &[], Some(1))),
            json!({"berths": []})
        );
        assert_eq!(
            changed(&lone, &at("root", &[], Some(0))),
            json!({"berths": ["south", "north"]})
        );
        assert_eq!(
            several.operated(&at("root", &[], Some(2)), AT, ""),
            Operated::Nothing
        );
    }

    /// A press on a TextField asks for its value by its label, starting
    /// from the value it holds, and what is typed is written as typed.
    #[test]
    fn a_text_field_asks_for_its_value_and_takes_what_is_typed() {
        let note = json!({"id": "root", "component": "TextField", "label": "Notes for the skipper", "value": {"@path": "/note"}});
        let field = surface(vec![note], json!({"note": "Mind the moorings"}));

        assert_eq!(
            field.operated(&at("root", &[], None), AT, ""),
            Operated::Asks {
                asks: "Notes for the skipper: ".to_string(),
                holding: "Mind the moorings".to_string(),
                obscured: false,
            }
        );
        assert_eq!(
            field.entered(&at("root", &[], None), "  Mind the fuel pontoon "),
            Some(Ok(json!({"note": "  Mind the fuel pontoon "})))
        );
    }

    /// A number field takes what a browser's number field holds: a number
    /// as HTML writes one, as the text typed, or nothing at all. What does
    /// not read as one changes nothing, and says so.
    #[test]
    fn a_number_field_takes_only_a_number_or_nothing() {
        let depth = json!({"id": "root", "component": "TextField", "label": "Depth", "variant": "number", "value": {"@path": "/depth"}});
        let field = surface(vec![depth], json!({"depth": "4"}));
        let typing = |typed| {
            field
                .entered(&at("root", &[], None), typed)
                .expect("the field is edited")
                .map(|model| model["depth"].clone())
        };

        for typed in ["42", "-3.5", ".5", "0.25", "1e3", "2.5E-2", "6e+1", ""] {
            assert_eq!(typing(typed), Ok(json!(typed)), "{typed:?}");
        }
        for typed in ["abc", "1.", "+1", "1,5", " 1", "1 ", "--1", "e3", "1e", "."] {
            assert_eq!(typing(typed), Err(NotEntered::NotANumber), "{typed:?}");
        }
    }

    fn moment(enabled: Value, value: &str) -> Surface {
        let mut input = json!({"id": "root", "component": "DateTimeInput", "label": "Start", "value": {"@path": "/start"}});
        for (key, on) in enabled.as_object().expect("flags") {
            input[key] = on.clone();
        }
        surface(vec![input], json!({"start": value}))
    }

    fn entered(surface: &Surface, typed: &str) -> Result<Value, NotEntered> {
        surface
            .entered(&at("root", &[], None), typed)
            .expect("the input is edited")
            .map(|model| model["start"].clone())
    }

    /// A press on a DateTimeInput asks for the date and the time in the form
    /// it takes them, starting from what it shows.
    #[test]
    fn a_date_time_input_asks_in_the_form_it_takes() {
        let both = moment(
            json!({"enableDate": true, "enableTime": true}),
            "2027-03-15T06:30:00",
        );

        assert_eq!(
            both.operated(&at("root", &[], None), AT, ""),
            Operated::Asks {
                asks: "Start (YYYY-MM-DD HH:MM): ".to_string(),
                holding: "2027-03-15 06:30".to_string(),
                obscured: false,
            }
        );
    }

    /// A changed date is written over the time already held, and a changed
    /// time over the date already held, to the second, as the renderer
    /// writes a change to each of its two fields.
    #[test]
    fn a_date_and_a_time_are_written_as_the_renderers_fields_write_them() {
        let both = json!({"enableDate": true, "enableTime": true});
        let held = moment(both.clone(), "2027-03-15T06:30:15");

        assert_eq!(
            entered(&held, "2027-03-16 06:30"),
            Ok(json!("2027-03-16T06:30:15"))
        );
        assert_eq!(
            entered(&held, "2027-03-15 05:45"),
            Ok(json!("2027-03-15T05:45:00"))
        );
        assert_eq!(
            entered(&held, "2027-03-16 05:45"),
            Ok(json!("2027-03-16T05:45:00"))
        );
        assert_eq!(
            entered(&held, "2027-03-15 06:30"),
            Ok(json!("2027-03-15T06:30:15"))
        );
        assert_eq!(
            entered(&moment(both.clone(), ""), "2027-03-16 05:45"),
            Ok(json!("2027-03-16T05:45:00"))
        );
        assert_eq!(
            entered(&moment(both, "07:15"), "2027-03-16 05:45"),
            Ok(json!("2027-03-16T05:45:00"))
        );
    }

    /// An input taking only a date writes the date alone, and one taking
    /// only a time writes the hours and minutes alone.
    #[test]
    fn a_date_alone_or_a_time_alone_is_written_alone() {
        let date = moment(json!({}), "2027-03-15");
        let time = moment(json!({"enableTime": true}), "06:30");

        assert_eq!(entered(&date, "2027-03-16"), Ok(json!("2027-03-16")));
        assert_eq!(entered(&time, "05:45"), Ok(json!("05:45")));
    }

    /// An empty entry on an input taking only a date, or only a time,
    /// clears it, as emptying the page's one field does.
    #[test]
    fn an_empty_entry_clears_a_date_alone_or_a_time_alone() {
        let date = moment(json!({}), "2027-03-15");
        let time = moment(json!({"enableTime": true}), "06:30");

        assert_eq!(entered(&date, ""), Ok(json!("")));
        assert_eq!(entered(&time, ""), Ok(json!("")));
    }

    /// What does not read as the date and time the input takes changes
    /// nothing, and says the form it does take.
    #[test]
    fn what_does_not_read_as_a_date_and_time_is_refused() {
        let both = moment(
            json!({"enableDate": true, "enableTime": true}),
            "2027-03-15T06:30:00",
        );
        let date = moment(json!({}), "2027-03-15");
        let refused = |form| Err(NotEntered::NotAMoment(form));

        for typed in [
            "",
            "2027-03-16",
            "05:45",
            "2027-02-30 05:45",
            "2027-03-16 25:00",
            "2027-03-16 05:45 x",
            "2027-03-16 5:45",
            "2027-3-16 05:45",
        ] {
            assert_eq!(
                entered(&both, typed),
                refused("YYYY-MM-DD HH:MM"),
                "{typed:?}"
            );
        }
        assert_eq!(entered(&date, "16/03/2027"), refused("YYYY-MM-DD"));
    }

    /// An input inside a list template writes into its own item.
    #[test]
    fn an_input_in_a_list_template_writes_into_its_own_item() {
        let components = vec![
            json!({"id": "root", "component": "List", "children": {"componentId": "pick", "path": "/tenders"}}),
            json!({"id": "pick", "component": "CheckBox", "label": "Award", "value": {"@path": "chosen"}}),
        ];
        let list = surface(
            components,
            json!({"tenders": [{"chosen": false}, {"chosen": false}]}),
        );

        assert_eq!(
            changed(&list, &at("pick", &[1], None)),
            json!({"tenders": [{"chosen": false}, {"chosen": true}]})
        );
    }

    /// An input inside a list template bound to `.` reads and writes its
    /// own item, as the renderer resolves it, and one bound through an
    /// empty segment reads where the renderer reads it, so a press on a
    /// ticked box takes the tick off.
    #[test]
    fn an_input_bound_to_its_own_item_reads_where_it_writes() {
        for (bound, model, ticked) in [
            (
                ".",
                json!({"awards": [false, true]}),
                json!({"awards": [false, false]}),
            ),
            (
                "/awards//1",
                json!({"awards": [false, true]}),
                json!({"awards": [false, false]}),
            ),
        ] {
            let components = vec![
                json!({"id": "root", "component": "List", "children": {"componentId": "pick", "path": "/awards"}}),
                json!({"id": "pick", "component": "CheckBox", "label": "Award", "value": {"@path": bound}}),
            ];
            let list = surface(components, model);

            assert_eq!(changed(&list, &at("pick", &[1], None)), ticked, "{bound}");
        }
    }

    /// The renderer makes an object, or an array where the next segment is
    /// an index, for each place on the way that holds nothing, and pads an
    /// array written past its end.
    #[test]
    fn a_write_makes_the_places_on_its_way() {
        assert_eq!(
            set(&json!(null), "/crew/day/0/name", json!("Morwenna")),
            Ok(json!({"crew": {"day": [{"name": "Morwenna"}]}}))
        );
        assert_eq!(
            set(&json!({"rows": ["a"]}), "/rows/2", json!("c")),
            Ok(json!({"rows": ["a", null, "c"]}))
        );
        assert_eq!(
            set(&json!({"a/b": {"~": 1}}), "/a~1b/~0", json!(2)),
            Ok(json!({"a/b": {"~": 2}}))
        );
        let furthest = set(&json!({}), "/rows/10000", json!("last")).expect("written");
        assert_eq!(furthest["rows"].as_array().map(Vec::len), Some(10_001));
    }

    /// The renderer refuses to write through a value that holds no others,
    /// into an array by a name, past its furthest index, or through a
    /// segment it forbids.
    #[test]
    fn a_write_the_renderer_refuses_names_where_it_was_refused() {
        for (model, pointer) in [
            (json!({"note": "text"}), "/note/body"),
            (json!({"rows": []}), "/rows/first"),
            (json!({"rows": []}), "/rows/10001"),
            (json!({"rows": []}), "/rows/01"),
            (json!({}), "/fresh/10001/name"),
            (json!({}), "/__proto__/name"),
            (json!("text"), "/note"),
            (json!({}), "/a/1/b/2/c/3/d/4/e/5/f/6/g/7/h/8/i/9/j/10/k/11/l/12/m/13/n/14/o/15/p/16/q/17/r/18/s/19/t/20/u/21/v/22/w/23/x/24/y/25/z/26/aa/27/bb/28/cc/29/dd/30/ee/31/ff/32/gg"),
            (json!({}), "/rows/10000/cells/1"),
        ] {
            assert_eq!(
                set(&model, pointer, json!(true)),
                Err(NotEntered::NoPlace(pointer.to_string())),
                "{pointer} in {model}"
            );
        }
    }
}
